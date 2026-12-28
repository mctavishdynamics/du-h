//! A video or a sound that plays in the window, in the place of its preview:
//! the pictures, the bar below them, and what the keys do.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use drive_daemon::reel::{self, Clock, Reel, Take};
use gpui::{Bounds, MouseMoveEvent, MouseUpEvent, Pixels, RenderImage, Size, canvas};

use super::scrub::clock as spoken;
use super::*;
use crate::sound::{Speaker, Volume};

/// The heights of the deck below the pictures: the row of keys, the words
/// where they have a row of their own, and the time as pictures or as a line.
const KEYS: f32 = 44.;
const WORDS: f32 = 32.;
const FILM: f32 = 48.;
const LINE: f32 = 26.;

/// In a narrower room the words stand below the keys.
const BESIDE: f32 = 760.;

/// In a lower room the time is a line, so that the video keeps its room.
const LOW: f32 = 250.;

/// Over the whole screen only the pictures stay after this long.
const STILL: Duration = Duration::from_secs(3);

/// Another computer makes the copies, and nothing tells when they are there.
const AGAIN: Duration = Duration::from_secs(15);

/// After this long the daemon may have closed the address.
const RESTED: Duration = Duration::from_secs(60);

/// A short wait shows nothing, so that a jump does not flicker.
const PATIENCE: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Form {
    Copy,
    Original,
    Low,
    /// The server converts it, to so many lines, or a song to [`SONG`]. The
    /// person agreed to it for this one file.
    Server(u64),
}

/// The kbit/s of a song that the server converts, in the place of the lines.
const SONG: u64 = 128;

/// Why a quality cannot be chosen.
const NO_COPY: &str = "There is no smaller copy yet. A computer of this vault with FFmpeg makes it.";
const NO_SERVER: &str = "This server does not convert songs, or cannot be asked now.";
const FINE: &str = "The original is as small as this already.";

/// What the window says when a video that the server converts ends early.
const LOST: &str = "The server no longer sends this file. It forgets a file after a pause of a few minutes.";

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
    ways: Option<(String, Value, Instant)>,
    /// The place that the pointer or a key chose and that is not shown yet.
    /// Before a video plays, it starts there.
    aim: Option<f64>,
    /// The place that the pointer is on.
    over: Option<f64>,
    /// How long the video that shows is, in seconds.
    long: f64,
    /// The person asked for the whole screen, and not only the whole window.
    whole: bool,
    stirred: Option<Instant>,
    /// Whether this window can play, for the program that was looked at.
    inside: Option<(PathBuf, bool)>,
}

impl Player {
    pub(super) fn new(cx: &mut Context<Drive>) -> Self {
        Self { bar: cx.focus_handle(), now: None, runs: 0, volume: Arc::new(AtomicU32::new(100)), muted: None, held: None, places: Default::default(), ways: None, aim: None, over: None, long: 0., whole: false, stirred: None, inside: None }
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
            on: true, waits: Some(Instant::now()), rests: None, ended: false, silent: false,
        });
        self.player.aim = None;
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
        self.player.aim = None;
        let Some(now) = &mut self.player.now else { return Ok(()) };
        let Some(reel) = now.reel.clone() else { return Ok(()) };
        // The one before ends first, so that two never work at a time.
        (now.take, now.speaker) = (None, None);
        now.clock.set(at);
        (now.waits, now.ended) = (Some(Instant::now()), false);
        let take = reel.start(at)?;
        if reel.facts().sound {
            now.speaker = Speaker::start(take.sound(), now.clock.clone(), at, volume).ok();
            now.silent = now.speaker.is_none();
            if now.silent && !reel.facts().pictures {
                return Err("This computer has no device for sound.".into());
            }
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
            if !facts.pictures && now.on {
                // Only the time moves.
                cx.notify();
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
        let failed = look.ended && if facts.pictures { now.picture.is_none() } else { look.nothing && now.clock.now() < 1. };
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
        if !facts.pictures {
            return Some(Duration::from_millis(100));
        }
        Some(Duration::from_secs_f64(if self.playing(run)?.on { (0.5 / facts.rate).clamp(0.004, 0.02) } else { 0.05 }))
    }

    /// Ends the video, and with it the decoder and the sound.
    pub(super) fn stop_playing(&mut self, cx: &mut Context<Self>) {
        self.player.held = None;
        self.player.aim = None;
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
        self.player.bar.contains_focused(window, cx) && !self.shown_file().is_some_and(|e| self.has_deck(&e))
    }

    /// Where this file is, or where it is to start. What is over begins anew.
    pub(super) fn place_of(&self, path: &str) -> f64 {
        match self.player.now.as_ref().filter(|n| n.path == path) {
            Some(n) if n.ended => 0.,
            Some(n) => n.at(),
            None => self.player.aim.unwrap_or(0.),
        }
    }

    /// Whether this file has a deck below its picture.
    pub(super) fn has_deck(&self, e: &Value) -> bool {
        (e["media"] == "video-poster" || is_sound(e)) && self.view != View::Trash
    }

    /// Whether this file plays in the window.
    pub(super) fn plays(&self, e: &Value) -> bool {
        self.player.now.as_ref().is_some_and(|n| n.key == key(e))
    }

    pub(super) fn play_or_pause(&mut self, cx: &mut Context<Self>) {
        let Some(now) = &mut self.player.now else {
            if let Some(e) = self.shown_file().filter(|e| self.online && self.has_deck(e)) {
                let path = self.list.path_of(&e);
                let at = self.place_of(&path);
                self.play_from(&path, Form::Copy, at, cx);
            }
            return;
        };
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
        if self.player.now.is_none() && self.player.long > 0. {
            self.player.aim = Some((self.player.aim.unwrap_or(0.) + by).clamp(0., self.player.long));
            return cx.notify();
        }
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
        if !self.shown_file().is_some_and(|e| self.has_deck(&e)) {
            return false;
        }
        self.player.stirred = Some(Instant::now());
        match k {
            "space" => self.play_or_pause(cx),
            "f" if self.shown_file().is_some_and(|e| is_sound(&e)) => return false,
            "f" => { self.player.whole = !self.player.whole; cx.notify() }
            _ if self.player.now.is_none() => return false,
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
    /// converts it. That is asked for each that is chosen, and again while a
    /// copy may still come.
    fn copies_of(&mut self, e: &Value, cx: &mut Context<Self>) -> Value {
        let (key, song) = (key(e), is_sound(e));
        let known = self.player.ways.as_ref().filter(|w| w.0 == key);
        let all = known.is_some_and(|w| ["720", "360"].iter().all(|n| matches!(text(&w.1["copies"], n), "ready" | "not-needed")) || (song && w.1["convertible"] == true));
        let have = known.map(|w| w.1.clone());
        if !self.online || all || known.is_some_and(|w| w.2.elapsed() < AGAIN) {
            return have.unwrap_or_default();
        }
        let have = have.unwrap_or_default();
        self.player.ways = Some((key.clone(), have.clone(), Instant::now()));
        // A song has no stored copies to look for.
        let ask = if song { json!({"op": "convertible"}) } else { json!({"op": "convertible", "path": self.list.path_of(e)}) };
        self.ask(ask, cx, move |this, r, cx| {
            if let (Some(known), Ok(v)) = (this.player.ways.as_mut().filter(|w| w.0 == key), r) {
                known.1 = v;
                cx.notify();
            }
        });
        have
    }

    /// Another file shows, so the next video asks anew and starts at its
    /// beginning.
    pub(super) fn other_shows(&mut self, e: &Value) {
        let key = key(e);
        if self.player.ways.take_if(|w| w.0 != key).is_some() && !self.plays(e) {
            (self.player.aim, self.player.over) = (None, None);
        }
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
    /// and in words where it comes from. They are always there, also before
    /// it plays. Without a player in this window another program plays what
    /// one presses.
    fn quality(&mut self, t: Theme, e: &Value, cx: &mut Context<Self>) -> (El, String) {
        let (inside, song) = (self.plays_inside(), is_sound(e));
        let ways = self.copies_of(e, cx);
        let now = self.player.now.as_ref().filter(|n| n.key == key(e));
        let copies = ways["copies"].clone();
        let copy = move |lines: u64| copies[lines.to_string()].as_str().unwrap_or("").to_string();
        let shown = match now.map(|n| (n.form, text(&n.facts, "playing"), n)) {
            Some((Form::Server(lines), ..)) => lines,
            Some((_, "copy", n)) => if n.facts["low"] == true { 360 } else { 720 },
            Some((_, "original", _)) | Some((Form::Original, ..)) => 0,
            Some((Form::Low, ..)) => 360,
            _ if copy(720) == "ready" => 720,
            _ => 0,
        };
        let plays = now.is_some();
        let lent = now.is_some_and(Playing::lent);
        let words = match now {
            Some(n) if n.facts.is_null() && lent => format!("The server opens the {}…", if song { "song" } else { "video" }),
            Some(n) if n.facts.is_null() => "Opening…".to_string(),
            Some(n) => form_words(&n.facts),
            None if song && inside => String::new(),
            None if !song && !ways["copies"].is_object() => String::new(),
            None if !inside => "Plays in another program.".to_string(),
            None if shown == 0 => "Plays the original.".to_string(),
            None => "Plays the smaller copy.".to_string(),
        };
        let path = self.list.path_of(e);
        let online = self.online;
        // Only this window can play what the server sends.
        let server = inside && ways["convertible"] == true;
        let all: &[(u64, &'static str, &'static str)] = match song {
            true => &[(0, "quality-original", "Original"), (SONG, "quality-128", "128k")],
            false => &[(0, "quality-original", "Original"), (720, "quality-720", "720p"), (360, "quality-360", "360p")],
        };
        let last = all[all.len() - 1].0;
        let keys = all.iter().map(|&(lines, id, label)| {
            let on = shown == lines;
            let ready = copy(lines) == "ready";
            let may = online && (lines == 0 || ready || server || on);
            let path = path.clone();
            let why = if !online { AWAY } else if song { NO_SERVER } else if copy(lines) == "not-needed" { FINE } else { NO_COPY };
            ui::unless(map::spot_if(div().id(id), id, label, may).role(Role::RadioButton).aria_label(label)
                .aria_toggled(if on { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                .h_full().px(em(12.)).flex().items_center().text_size(em(12.)).tab_index(0)
                .when(lines == 0, |d| d.rounded_l(em(3.))).when(lines == last, |d| d.rounded_r(em(3.)))
                .when(lines > 0, |d| d.border_l_1().border_color(t.edge))
                .map(|d| if on { d.bg(t.chosen()).text_color(t.text).shadow(vec![theme::sunk()]) } else {
                    d.bg(t.face()).text_color(t.ink).shadow(theme::raised().into_iter().take(1).collect()).when(may, |d| d.cursor_pointer().hover(move |s| s.bg(t.face_hover())))
                })
                .when(!may && !on, |d| d.opacity(0.55))
                .focus_visible(move |s| s.shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), if on { t.text } else { t.ink }).spread_radius(px(2.)).inset()]))
                .when(may && !(on && plays), |d| d.on_click(cx.listener(move |this, _, _, cx| {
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
                .child(label), may, why)
        }).collect::<Vec<_>>();
        let row = div().id("quality").role(Role::RadioGroup).aria_label("Quality").flex_none().h(em(28.)).flex().rounded(em(4.)).border_1().border_color(t.edge)
            .shadow(vec![gpui::BoxShadow::new(px(0.), px(1.), theme::black(0.32)).blur_radius(px(3.))]).children(keys);
        (row.into_any_element(), words)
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
        let song = lines == SONG;
        let it = if song { "song" } else { "video" };
        let first = if song { "The server can send this song in small pieces, so that it starts sooner on a slow connection. It saves nothing.".to_string() } else { format!("This video has no {lines}p copy. The server can make it smaller while you watch, and saves nothing.") };
        let first = format!("{first} For that it gets the key of this one {it}, and no other key.");
        let last = format!("Whoever controls the server can read the {it} meanwhile, and could copy its key. A copied key goes on opening this version of this file, and nothing else.");
        let body = vec![div().child(first).into_any_element(),
            p("It forgets the key when you choose Original, open another file or lock, or after 3 minutes without a player."),
            div().child(last).into_any_element()];
        let path = path.to_string();
        (format!("Let the server convert it while you {}?", if song { "listen" } else { "watch" }), body, vec![
            button(t, "modal-cancel", "Cancel", Kind::Plain, true, cx.listener(|this, _, w, cx| this.cancel(&Cancel, w, cx))).into_any_element(),
            button(t, "modal-ok", if song { format!("Play at {SONG}k") } else { format!("Play in {lines}p") }, Kind::Primary, true, cx.listener(move |this, _, _, cx| this.lend(&path, lines, cx))).into_any_element(),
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

    /// The sign of a sound in the place of the pictures, with the round key
    /// until it plays.
    pub(super) fn song(&self, t: Theme, e: &Value, cx: &mut Context<Self>) -> El {
        let now = self.player.now.as_ref().filter(|n| n.key == key(e));
        let slow = now.is_some_and(|n| n.waits.is_some_and(|w| w.elapsed() > PATIENCE));
        let name = format!("Sound {}", text(e, "name"));
        map::spot(div().id("song"), "song", name.clone()).role(Role::Image).aria_label(name).size_full().relative().flex().flex_col().items_center().justify_center().gap(em(16.)).cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.play_or_pause(cx);
            }))
            .map(|d| if now.is_none() && self.online { d.child(round_key(t)) } else { d.child(gpui::svg().path("audio").size(em(72.)).text_color(t.mark)) })
            .when(slow, |d| d.child(map::spot(div().id("video-waits"), "video-waits", "Loading…").role(Role::Status).aria_label("Loading…").absolute().bottom(em(12.)).px(em(12.)).py(em(6.)).rounded(em(4.)).bg(theme::black(0.6)).text_color(gpui::white()).child("Loading…")))
            .into_any_element()
    }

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

    /// How high the deck is in a room.
    pub(super) fn deck_height(&self, e: &Value, room: Size<f32>) -> f32 {
        KEYS + if self.film_shows(e, room) { FILM } else { LINE } + if room.width < BESIDE { WORDS } else { 0. }
    }

    fn film_shows(&self, e: &Value, room: Size<f32>) -> bool {
        room.height >= LOW && self.film(e).is_some()
    }

    /// The deck below the pictures: the time, play and pause, how loud it is,
    /// what plays, the quality and the whole screen. It is the same before
    /// and while the video plays.
    pub(super) fn deck(&mut self, t: Theme, e: &Value, room: Size<f32>, cx: &mut Context<Self>) -> El {
        let song = is_sound(e);
        if !song {
            self.want_picture(e, scrub::ROLE, cx);
        }
        let (seg, words) = self.quality(t, e, cx);
        let film = if self.film_shows(e, room) { self.film(e) } else { None };
        let now = self.player.now.as_ref().filter(|n| n.key == key(e));
        let facts = now.and_then(|n| n.reel.as_ref()).map(|r| r.facts());
        let all = facts.map_or_else(|| self.film(e).map_or(0., |f| f.seconds()), |f| f.seconds);
        let (on, plays) = (now.is_some_and(|n| n.on), now.is_some());
        let lent = now.is_some_and(Playing::lent);
        let silent = now.is_some_and(|n| n.silent);
        let at = self.player.aim.or(now.map(|n| n.clock.now())).unwrap_or(0.).min(if all > 0. { all } else { f64::MAX });
        self.player.long = all;
        let part = if all > 0. { (at / all) as f32 } else { 0. };
        let inside = self.plays_inside();
        let time = |id: &'static str, s: String| map::spot(div().id(id), id, s.clone()).flex_none().text_size(em(12.)).child(s);
        let loud = self.player.volume.load(Ordering::Relaxed);
        let sound = facts.is_none_or(|f| f.sound);
        let narrow = room.width < 520.;
        let beside = room.width >= BESIDE;
        let place = format!("Place in the {}. {} of {}", if song { "sound" } else { "video" }, spoken(at as u64), spoken(all as u64));
        let line = self.time_line(t, place, film, part, room.width, cx);
        let says = (!words.is_empty()).then(|| map::spot(div().id("quality-words"), "quality-words", words.clone()).role(Role::Status).aria_label(words.clone())
            .flex_1().min_w(em(0.)).px(em(4.)).flex().items_center().gap(em(8.))
            .child(if lent { ui::lamp(t.pending) } else { div().size(em(8.)).flex_none().rounded_full().bg(t.text) })
            .child(div().flex_1().min_w(em(0.)).line_clamp(2).text_size(em(12.)).line_height(em(15.)).text_color(t.soft).child(words)));
        let may = self.online || plays;
        let (sign, label) = if on { ("pause", "Pause") } else { ("play", if inside { "Play" } else { "Play in another program" }) };
        let (says, below) = if beside { (says, None) } else { (None, says) };
        let full = self.full && self.player.whole;
        div().track_focus(&self.player.bar).flex_none().flex().flex_col().bg(t.bar()).border_t_1().border_color(t.seam)
            .child(line)
            .child(div().h(em(KEYS - 1.)).flex_none().px(em(12.)).flex().items_center().gap(em(8.))
                .child(ui::unless(ui::square(t, "play", sign, label, may, cx.listener(|this, _, _, cx| this.play_or_pause(cx))), may, AWAY))
                .map(|d| if !inside { d } else if !sound || silent {
                    let why = if sound { "No device for sound" } else { "No sound" };
                    d.child(map::spot(div().id("video-silent"), "video-silent", why).flex_none().text_size(em(12.)).text_color(t.soft).child(why))
                } else {
                    d.child(ui::square(t, "video-mute", if loud == 0 { "mute" } else { "loud" }, if loud == 0 { "Sound on" } else { "Mute" }, true, cx.listener(|this, _, _, cx| this.mute(cx))))
                        .when(!narrow, |d| d.child(self.volume(t, loud, cx)))
                })
                .child(div().flex_none().flex().gap(em(4.)).text_color(t.soft)
                    .child(time("video-at", spoken(at as u64)).font_weight(FontWeight::SEMIBOLD).text_color(t.text))
                    .when(all > 0. && room.width >= 440., |d| d.child(div().text_size(em(12.)).child("/")).child(time("video-length", spoken(all as u64)))))
                .map(|d| match says { Some(w) => d.child(w), None => d.child(div().flex_1()) })
                .child(seg)
                .when(!song, |d| d.child(ui::square(t, "video-full", if full { "shrink" } else { "full" }, if full { "Leave full screen" } else { "Full screen" }, true, cx.listener(|this, _, w, cx| this.whole_screen(w, cx))))))
            .children(below.map(|w| div().h(em(WORDS)).flex_none().px(em(8.)).pb(em(6.)).flex().items_center().child(w)))
            .into_any_element()
    }

    /// The time of the video: a row of its own pictures, or a line while there
    /// are none. The place under the pointer shows larger above it.
    fn time_line(&self, t: Theme, words: String, film: Option<scrub::Film>, part: f32, wide: f32, cx: &mut Context<Self>) -> El {
        let place = self.player.places[Knob::Place as usize].clone();
        let long = self.player.long;
        let over = self.player.held.is_some_and(|k| k == Knob::Place).then_some(self.player.aim).flatten().or(self.player.over).filter(|_| long > 0.);
        let sheet = film.clone().or_else(|| self.shown_file().and_then(|e| self.film(&e)));
        let peek = over.map(|at| {
            let (w, words) = (sheet.as_ref().map_or(56., |f| f.width), spoken(at as u64));
            let box_ = place.get();
            let line = f32::from(box_.size.width);
            let x = (line * (at / long) as f32).clamp(w / 2. + 4., (line - w / 2. - 4.).max(w / 2. + 4.));
            div().absolute().bottom(gpui::relative(1.)).mb(em(8.)).left(px(x - w / 2.)).w(px(w)).flex().flex_col().overflow_hidden().rounded(em(4.)).border_1().border_color(t.edge).bg(gpui::rgb(0x333333))
                .shadow(vec![gpui::BoxShadow::new(px(0.), px(6.), theme::black(0.45)).blur_radius(px(18.))])
                .children(sheet.as_ref().map(|f| f.at(at)))
                .child(map::spot(div().id("moment"), "moment", words.clone()).py(em(1.)).text_center().text_size(em(12.)).child(words))
        });
        let base = self.slider("video-place", words, Knob::Place, cx)
            .on_mouse_move(cx.listener(move |this, m: &MouseMoveEvent, _, cx| {
                this.player.over = Some(along(place.get(), m.position.x) * this.player.long);
                cx.notify();
            }))
            .on_hover(cx.listener(|this, on: &bool, _, cx| if !*on { this.player.over = None; cx.notify() }));
        let edge = theme::black(0.5);
        match film {
            Some(f) => {
                let all = f.cells(wide, FILM);
                let each = wide / all as f32;
                map::spot(base, "video-film", "The pictures of the video").h(em(FILM)).w_full().flex_none()
                    .child(div().absolute().inset_0().flex().overflow_hidden().bg(gpui::rgb(0x333333))
                        .children((0..all).map(|i| div().w(em(each)).h_full().flex_none().relative().overflow_hidden().when(i + 1 < all, |d| d.border_r_1().border_color(gpui::rgb(0x2b2b2b)))
                            .child(f.frame((i as f64 + 0.5) / all as f64 * f.seconds(), each, FILM))))
                        .child(div().absolute().top_0().bottom_0().right_0().left(gpui::relative(part)).bg(gpui::hsla(0., 0., 0.157, 0.55))))
                    .child(div().absolute().top(em(-3.)).bottom(em(-3.)).left(gpui::relative(part)).ml(em(-1.)).w(em(3.)).rounded(em(2.)).bg(t.text).shadow(vec![gpui::BoxShadow::new(px(0.), px(0.), edge).spread_radius(px(1.))]))
                    .child(div().absolute().top(em(-6.)).left(gpui::relative(part)).ml(em(-6.)).w(em(13.)).h(em(9.)).rounded(em(3.)).bg(t.face()).border_1().border_color(t.edge))
                    .children(peek).into_any_element()
            }
            None => div().h(em(LINE)).flex_none().px(em(12.)).pt(em(6.)).child(base.h(em(20.)).child(rail(t, part)).child(ball(t, part)).children(peek)).into_any_element(),
        }
    }

    fn volume(&self, t: Theme, loud: u32, cx: &mut Context<Self>) -> El {
        let part = loud as f32 / 100.;
        self.slider("video-volume", format!("Volume. {loud} percent"), Knob::Volume, cx).h(em(24.)).w(em(72.)).mx(em(6.)).flex_none().child(rail(t, part)).child(ball(t, part)).into_any_element()
    }

    /// What the pointer and the arrow keys move.
    fn slider(&self, id: &'static str, words: String, knob: Knob, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let place = self.player.places[knob as usize].clone();
        let seen = place.clone();
        let me = cx.entity().downgrade();
        let t = Theme::now();
        map::spot(div().id(id), id, words.clone()).role(Role::Slider).aria_label(words).tab_index(0).relative().flex().items_center().cursor_pointer().rounded(em(4.))
            .focus_visible(move |s| ui::ring(s, t.text))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, m: &gpui::MouseDownEvent, _, cx| {
                this.player.held = Some(knob);
                this.turn(knob, along(place.get(), m.position.x), cx);
            }))
            .on_key_down(cx.listener(move |this, k: &KeyDownEvent, _, cx| {
                let by = match k.keystroke.key.as_str() { "left" | "down" => -1., "right" | "up" => 1., "enter" if knob == Knob::Place && this.player.now.is_none() => {
                    this.play_or_pause(cx);
                    return cx.stop_propagation();
                } _ => return };
                match knob {
                    Knob::Place => this.go_by(by * 5., cx),
                    Knob::Volume => {
                        let v = this.player.volume.load(Ordering::Relaxed) as f64 + by * 5.;
                        this.set_volume(v.max(0.) as u32, cx);
                    }
                }
                cx.stop_propagation();
            }))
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

    // -- over the whole screen -----------------------------------------------------------

    fn whole_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.player.whole = !self.player.whole;
        self.stir();
        if self.player.whole && !self.full {
            self.show_full(window, cx);
        }
        cx.notify();
    }

    /// The window follows what the person asked for. What closes the view,
    /// and a file that is no video, leave the whole screen too.
    pub(super) fn fit_screen(&mut self, window: &mut Window) {
        if !self.player.whole {
            return;
        }
        if !self.full || !self.shown_file().is_some_and(|e| self.has_deck(&e) && !is_sound(&e)) {
            self.player.whole = false;
        }
        if self.player.whole != window.is_fullscreen() {
            window.toggle_fullscreen();
        }
    }

    pub(super) fn on_whole_screen(&self) -> bool {
        self.full && self.player.whole
    }

    pub(super) fn stir(&mut self) {
        self.player.stirred = Some(Instant::now());
    }

    /// Nothing moved for a while, so only the pictures show.
    pub(super) fn still(&self) -> bool {
        self.on_whole_screen() && self.player.now.as_ref().is_some_and(|n| n.on) && self.player.stirred.is_none_or(|s| s.elapsed() > STILL)
    }

    /// The knob goes to a part of its line.
    fn turn(&mut self, knob: Knob, part: f64, cx: &mut Context<Self>) {
        match knob {
            Knob::Volume => self.set_volume((part * 100.).round() as u32, cx),
            Knob::Place => if self.player.long > 0. {
                self.player.aim = Some(part * self.player.long);
                cx.notify();
            },
        }
    }

    /// A video goes to the place only now, so that it is not opened anew at
    /// every place on the way.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        if self.player.held.take() == Some(Knob::Place) && let Some(at) = self.player.aim {
            if self.player.now.is_some() {
                self.player.aim = None;
                self.go_to(at, cx);
            } else {
                self.play_or_pause(cx);
            }
        }
        cx.notify();
    }
}

fn rail(t: Theme, part: f32) -> gpui::Div {
    div().w_full().h(em(6.)).rounded(em(3.)).bg(t.well).child(div().h_full().w(gpui::relative(part)).rounded(em(3.)).bg(t.text))
}

fn ball(t: Theme, part: f32) -> gpui::Div {
    div().absolute().left(gpui::relative(part)).ml(em(-7.)).size(em(14.)).rounded_full().bg(t.face()).border_1().border_color(t.edge)
}

/// The round key on a video that does not play yet.
pub(super) fn round_key(t: Theme) -> gpui::Div {
    div().size(em(64.)).flex_none().rounded_full().flex().items_center().justify_center().bg(t.face()).border_1().border_color(t.edge)
        .shadow(vec![gpui::BoxShadow::new(px(0.), px(6.), theme::black(0.35)).blur_radius(px(20.))])
        .child(gpui::svg().path("play").size(em(26.)).ml(em(2.)).text_color(t.ink))
}

/// Whether a file is only sound, as its name says.
pub(super) fn is_sound(e: &Value) -> bool {
    !is_folder(e) && ui::kind_icon(e) == "audio"
}

fn ask_for(path: &str, form: Form) -> Value {
    if let Form::Server(lines) = form {
        return json!({"op": "play", "path": path, "server": if lines == SONG { 0 } else { lines }});
    }
    json!({"op": "play", "path": path, "original": form == Form::Original, "low": form == Form::Low})
}

fn form_words(v: &Value) -> String {
    if v["playing"] == "server" {
        if v["width"] == 0 {
            return format!("Converted live by the server, {SONG} kbit/s. It can read this song until you choose Original or leave it.");
        }
        return format!("Converted live by the server, {} by {}. It can read this video until you choose Original or leave it.", v["width"], v["height"]);
    }
    let bytes = ui::size(v["size"].as_u64().unwrap_or(0));
    if v["playing"] == "copy" {
        format!("Smaller copy, {} by {}, {bytes}.", v["width"], v["height"])
    } else {
        format!("Original, {bytes}.")
    }
}
