//! AppKit-only live HUD. The webview is reserved for the transcript card.
mod glass;
use self::glass::SpeechGlass;
use crate::{AppState, Status};
use objc2::{rc::Retained, MainThreadMarker};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSFont, NSFontWeightMedium, NSForegroundColorAttributeName,
    NSLineBreakMode, NSPanel, NSScreen, NSTextField, NSWindowCollectionBehavior as Behavior,
    NSWindowSharingType, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSMutableCopying, NSPoint, NSRange, NSRect, NSSize, NSString, NSTimer};
use std::{
    cell::RefCell,
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_nspanel::ManagerExt;

thread_local! {
    static PILL: RefCell<Option<Pill>> = const { RefCell::new(None) };
}
static UPDATE_QUEUED: AtomicBool = AtomicBool::new(false);
// Native light and the protected, scrollable text layer share this baseline.
// Reserve the maximum review area so the top edge never shifts during speech.
const WIDTH: f64 = 336.;
const BASE: f64 = 260.;
const TEXT_COLOR: u32 = 0xFAF7FF;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Face {
    Idle,
    Dictation,
    Listening,
    LiveResult,
    Working,
    Review,
    Result,
    Error,
}

impl Face {
    fn of(status: &Status, visible: bool) -> Self {
        if status.ambient {
            return if status.ambient_capturing && visible && matches!(status.phase.as_str(), "success" | "error") {
                Self::LiveResult
            } else if status.ambient_capturing {
                Self::Listening
            } else {
                Self::Working
            };
        }
        if !visible {
            return Self::Idle;
        }
        match status.phase.as_str() {
            "recording" => Self::Dictation,
            "transcribing" | "deciding" | "cleaning" | "delivering" => Self::Review,
            "success" => Self::Result,
            "error" => Self::Error,
            _ => Self::Idle,
        }
    }
    fn card(self) -> bool {
        matches!(self, Self::Review | Self::Result | Self::LiveResult | Self::Error)
    }
    fn compact(self) -> bool {
        matches!(self, Self::Listening | Self::Working)
    }
    fn size(self, height: f64) -> (f64, f64) {
        if self == Self::Idle {
            (0., 0.)
        } else if self.compact() {
            (214., 42.)
        } else {
            (300., height - 14.)
        }
    }
    fn microphone(self) -> bool {
        matches!(self, Self::Dictation | Self::Listening | Self::LiveResult)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Anchor {
    x: f64,
    y: f64,
    neck: f64,
    depth: f64,
}

impl Anchor {
    fn hovered(self, x: f64, y: f64, size: (f64, f64)) -> bool {
        let half = self.neck.max(size.0) / 2.;
        half > 0. && (x-self.x).abs() <= half + 5.
            && (self.y - size.1 - 10. ..= self.y + self.depth).contains(&y)
    }
    fn new(frame: NSRect, menu: f64, depth: f64, left: NSRect, right: NSRect) -> Self {
        let top = frame.origin.y + frame.size.height;
        let a = left.origin.x + left.size.width;
        let b = right.origin.x;
        if depth > 0. && left.size.width > 0. && right.size.width > 0. && b > a {
            Self {
                x: (a + b) / 2.,
                y: top - depth,
                neck: b - a + 4.,
                depth,
            }
        } else {
            Self {
                x: frame.origin.x + frame.size.width / 2.,
                y: top - menu.max(0.),
                neck: 60.,
                depth: 0.,
            }
        }
    }
    fn card(self, height: f64) -> NSRect {
        rect(self.x - 150., self.y - height, 300., height)
    }
    fn panel(self) -> NSRect {
        rect(self.x - WIDTH / 2., self.y - BASE, WIDTH, BASE + self.depth)
    }
    fn lens_area(self, width: f64, drop: f64) -> [f64; 4] {
        // Text starts below the camera. Glass starts at the panel top, inside the rim.
        let width = width.max(self.neck) - 4.;
        [(WIDTH - width) / 2., 0., width, self.depth + drop - 2.]
    }
}

// AppKit addresses the label in UTF-16. Never fade an entire long draft on a revision.
fn arriving_words(previous: &str, text: &str) -> Vec<NSRange> {
    let common = text.chars().zip(previous.chars())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();
    let mut end = text.encode_utf16().count();
    let mut words = Vec::new();
    for part in text[common..].rsplit(char::is_whitespace) {
        let length = part.encode_utf16().count();
        if length > 0 {
            words.push(NSRange::new(end - length, length));
            if words.len() == 6 {
                break;
            }
        }
        end = end.saturating_sub(length + 1);
    }
    words.reverse();
    words
}

fn word_opacity(elapsed: f64, index: usize) -> f64 {
    let t = ((elapsed - index as f64 * 0.045) / 0.34).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

struct Pill {
    panel: Retained<NSPanel>,
    label: Retained<NSTextField>,
    glass: Retained<SpeechGlass>,
    lens: Option<(Anchor, f64, f64)>,
    timer: Option<Retained<NSTimer>>,
    anchor: Anchor,
    face: Face,
    height: f64,
    progress: f64,
    transition: (Instant, f64),
    level: f64,
    energy: f64,
    started: Instant,
    reduce_motion: bool,
    text: String,
    fade: Option<(Instant, Vec<NSRange>)>,
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

fn srgb(rgb: u32, alpha: f64) -> Retained<NSColor> {
    let channel = |shift: u32| f64::from((rgb >> shift) & 0xff) / 255.;
    NSColor::colorWithSRGBRed_green_blue_alpha(channel(16), channel(8), channel(0), alpha)
}

impl Pill {
    fn new(mtm: MainThreadMarker) -> Option<Self> {
        let frame = rect(0., 0., WIDTH, BASE);
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            frame,
            NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setTitle(&NSString::from_str("Selflayer camera island"));
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setOpaque(false);
        panel.setHasShadow(false);
        panel.setFloatingPanel(true);
        panel.setLevel(26);
        panel.setHidesOnDeactivate(false);
        panel.setIgnoresMouseEvents(true);
        panel.setSharingType(NSWindowSharingType::None);
        panel.setCollectionBehavior(
            Behavior::CanJoinAllSpaces
                | Behavior::FullScreenAuxiliary
                | Behavior::CanJoinAllApplications
                | Behavior::IgnoresCycle,
        );
        let glass = SpeechGlass::new(mtm, frame)?;
        let label = NSTextField::labelWithString(&NSString::from_str("Dictating…"), mtm);
        label.setFont(Some(&NSFont::systemFontOfSize_weight(13., unsafe {
            NSFontWeightMedium
        })));
        label.setTextColor(Some(&srgb(TEXT_COLOR, 1.)));
        label.setUsesSingleLineMode(true);
        label.setLineBreakMode(NSLineBreakMode::ByTruncatingHead);
        label.setDrawsBackground(false);
        label.setHidden(true);
        glass.addSubview(&label);
        panel.setContentView(Some(&glass));
        Some(Self {
            panel,
            label,
            glass,
            lens: None,
            timer: None,
            anchor: Anchor::default(),
            face: Face::Idle,
            height: 64.,
            progress: 0.,
            transition: (Instant::now(), 0.),
            level: 0.,
            energy: 0.,
            started: Instant::now(),
            reduce_motion: false,
            text: String::new(),
            fade: None,
        })
    }

    fn render(&mut self, status: &Status, face: Face) {
        let workspace = NSWorkspace::sharedWorkspace();
        self.reduce_motion = workspace.accessibilityDisplayShouldReduceMotion();
        self.glass.set_solid(
            workspace.accessibilityDisplayShouldReduceTransparency()
                || workspace.accessibilityDisplayShouldIncreaseContrast(),
        );
        if (face == Face::Idle) != (self.face == Face::Idle) {
            self.transition = (Instant::now(), self.progress);
        }
        if !face.card() {
            self.height = 64.;
        }
        if face != self.face {
            self.energy = 0.;
        }
        self.face = face;
        self.level = if face.microphone() && status.level.is_finite() {
            f64::from(status.level.clamp(0., 1.))
        } else {
            0.
        };
        let text = match face {
            Face::Dictation if !status.text.is_empty() => status.text.as_str(),
            Face::Dictation => "Dictating…",
            Face::Listening if status.message.starts_with("Live · ") && status.message != "Live · Listening" => &status.message,
            Face::Listening => "Selfie Live",
            Face::Working if status.phase == "ambient_starting" => "Starting Live…",
            Face::Working if status.message == "Live · Omni" => "Reading the window…",
            Face::Working => "Working…",
            _ => "",
        };
        let changed = self.text != text;
        if changed {
            self.label.setStringValue(&NSString::from_str(text));
            self.label.setTextColor(Some(&srgb(TEXT_COLOR, 1.)));
            self.fade = (!self.reduce_motion && face == Face::Dictation && !status.text.is_empty())
                .then(|| (Instant::now(), arriving_words(&self.text, text)));
            self.text.clear();
            self.text.push_str(text);
        }
        if changed || self.reduce_motion {
            self.animate_text();
        }
        self.animate_meter();
        if !self.reduce_motion
            && (self.progress != self.goal()
                || face.microphone()
                || matches!(face, Face::Working | Face::Review))
        {
            self.start_animation();
        }
    }

    fn animate_text(&mut self) {
        let Some((start, words)) = &self.fade else {
            return;
        };
        let elapsed = start.elapsed().as_secs_f64();
        if self.reduce_motion || words.is_empty() || word_opacity(elapsed, words.len() - 1) == 1. {
            self.fade = None;
            self.label.setStringValue(&NSString::from_str(&self.text));
            self.label.setTextColor(Some(&srgb(TEXT_COLOR, 1.)));
            return;
        }
        let styled = self.label.attributedStringValue().mutableCopy();
        for (i, &range) in words.iter().enumerate() {
            let alpha = word_opacity(elapsed, i);
            let color = NSColor::colorWithSRGBRed_green_blue_alpha(
                (170. + 80. * alpha) / 255., 247. / 255., 1., alpha,
            );
            // Ranges refer to the exact string currently in the label.
            unsafe { styled.addAttribute_value_range(NSForegroundColorAttributeName, &color, range) };
        }
        self.label.setAttributedStringValue(&styled);
    }

    fn goal(&self) -> f64 {
        if self.face == Face::Idle {
            0.
        } else {
            1.
        }
    }

    fn animate_meter(&mut self) {
        let (start, from) = self.transition;
        let t = (start.elapsed().as_secs_f64() / 0.26).min(1.);
        let settled = self.reduce_motion || t >= 1. || self.face.card();
        self.progress = if settled {
            self.goal()
        } else {
            self.goal() + (from - self.goal()) * (1. - t).powi(3)
        };
        let level = self.level.sqrt();
        self.energy += (level - self.energy) * if level > self.energy { 0.72 } else { 0.38 };
        let phase = if self.reduce_motion {
            0.7
        } else {
            self.started.elapsed().as_secs_f64() * 3.9
        };
        let compact = self.face.compact();
        self.label
            .setHidden(self.text.is_empty() || self.progress < 0.65);
        if !self.text.is_empty() {
            self.label.setFrame(if compact {
                rect(WIDTH / 2. - 51., BASE - 31., 115., 19.)
            } else {
                rect(70., BASE - 35., 205., 19.)
            });
            self.label
                .setAlphaValue(((self.progress - 0.65) / 0.35).clamp(0., 1.));
        }
        self.glass.set_signal(
            self.anchor,
            self.face,
            self.height,
            self.progress,
            phase,
            self.energy,
        );
        let (w, h) = self.face.size(self.height);
        let lens = (self.progress == 1. && w > 0. && super::LIVE_GLASS.load(Ordering::Relaxed))
            .then_some((self.anchor, w, h));
        if lens != self.lens {
            self.lens = lens;
            let area = lens.map_or([0.; 4], |(a, w, h)| a.lens_area(w, h));
            super::lens(&self.panel, 2, area);
        }
        if self.reduce_motion
            || (self.progress == self.goal()
                && matches!(self.face, Face::Idle | Face::Result | Face::Error))
        {
            if let Some(timer) = self.timer.take() {
                timer.invalidate();
            }
        }
    }

    fn start_animation(&mut self) {
        if self.reduce_motion || self.timer.is_some() {
            return;
        }
        self.started = Instant::now();
        let tick = block2::RcBlock::new(|_: NonNull<NSTimer>| {
            PILL.with(|slot| {
                if let Some(pill) = slot.borrow_mut().as_mut().filter(|p| !p.reduce_motion) {
                    pill.animate_text();
                    pill.animate_meter();
                }
            });
        });
        // The block captures nothing and AppKit runs it on the main run loop.
        let timer =
            unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1. / 32., true, &tick) };
        timer.setTolerance(0.005);
        self.timer = Some(timer);
    }
}

pub(super) fn hover(x: f64, y: f64) -> bool {
    PILL.with(|slot| slot.try_borrow().is_ok_and(|pill| pill.as_ref().is_some_and(|p| {
        p.anchor.hovered(x, y, p.face.size(p.height))
    })))
}

pub(super) fn init() {
    if let Some(mtm) = MainThreadMarker::new() {
        PILL.with(|slot| *slot.borrow_mut() = Pill::new(mtm));
    }
}

pub(super) fn place(app: &AppHandle, center: Option<(f64, f64)>) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let screens = NSScreen::screens(mtm);
    // Keep the existing anchor while the focused-display lookup is in flight.
    if screens.count() > 1
        && center.is_none()
        && PILL.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(|p| p.anchor != Anchor::default())
        })
    {
        return true;
    }
    let screen = center
        .and_then(|(x, y)| {
            screens.iter().find(|screen| {
                let f = screen.frame();
                (f.origin.x..f.origin.x + f.size.width).contains(&x)
                    && (f.origin.y..f.origin.y + f.size.height).contains(&y)
            })
        })
        .or_else(|| screens.iter().find(|s| s.safeAreaInsets().top > 0.))
        .or_else(|| screens.firstObject());
    let Some(screen) = screen else { return false };
    let f = screen.frame();
    let work = screen.visibleFrame();
    let anchor = Anchor::new(
        f,
        f.origin.y + f.size.height - work.origin.y - work.size.height,
        screen.safeAreaInsets().top,
        screen.auxiliaryTopLeftArea(),
        screen.auxiliaryTopRightArea(),
    );
    PILL.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(pill) = slot.as_mut() else { return };
        if pill.anchor != anchor {
            pill.anchor = anchor;
            pill.panel.setFrame_display(anchor.panel(), true);
            if let Ok(companion) = app.get_webview_panel("companion") {
                companion.as_panel().setFrame_display(rect(anchor.x-190.,anchor.y-368.,380.,368.),true);
                companion.order_front_regardless();
                super::activity_lens(app);
            }
            pill.animate_meter();
            if let Ok(card) = app.get_webview_panel("island") {
                card.as_panel()
                    .setFrame_display(anchor.card(pill.height), true);
            }
            let frame = pill.panel.frame();
            crate::diagnostic(
                app,
                &format!(
                    "Camera island x={} y={} neck={} depth={} panel_top={}",
                    anchor.x,
                    anchor.y,
                    anchor.neck,
                    anchor.depth,
                    frame.origin.y + frame.size.height
                ),
            );
        }
        if !pill.panel.isVisible() {
            pill.panel.orderFrontRegardless();
        }
    });
    screens.count() > 1 && center.is_none()
}

pub(super) fn layout(app: &AppHandle, height: f64) {
    PILL.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(pill) = slot.as_mut() else { return };
        if let Ok(card) = app.get_webview_panel("island") {
            if pill.face.card() && pill.height != height {
                let _ = app.emit_to("companion", "island-size", pill.face.size(height));
            }
            pill.height = height;
            let frame = pill.anchor.card(height);
            if card.as_panel().frame() != frame {
                card.as_panel().setFrame_display(frame, true);
            }
            pill.animate_meter();
        }
    });
}

fn update(app: &AppHandle) {
    let state = app.state::<AppState>();
    let status = state
        .status
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let face = Face::of(&status, super::VISIBLE.load(Ordering::Relaxed));
    let opening = PILL.with(|slot| {
        slot.borrow().as_ref().is_some_and(|p| {
            p.anchor == Anchor::default() || (p.face == Face::Idle && face != Face::Idle)
        })
    });
    if opening {
        super::place_island(app);
    }
    PILL.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(pill) = slot.as_mut() else { return };
        let previous = pill.face.size(pill.height);
        pill.render(&status, face);
        let size = face.size(pill.height);
        if size != previous {
            let _ = app.emit_to("companion", "island-size", size);
        }
        if let Ok(card) = app.get_webview_panel("island") {
            if face.card() && !card.is_visible() {
                card.as_panel()
                    .setFrame_display(pill.anchor.card(pill.height), true);
                card.order_front_regardless();
            } else if !face.card() && card.is_visible() {
                card.hide();
            }
        }
    });
}

pub(crate) fn queue_update(app: &AppHandle) {
    if UPDATE_QUEUED.swap(true, Ordering::AcqRel) {
        return;
    }
    let target = app.clone();
    if app
        .run_on_main_thread(move || {
            UPDATE_QUEUED.store(false, Ordering::Release);
            update(&target);
        })
        .is_err()
    {
        UPDATE_QUEUED.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn draft_fades_only_new_text_in_reading_order() {
        assert_eq!(arriving_words("hi 👋 пр", "hi 👋 привет  🌎"),
                   [NSRange::new(8, 4), NSRange::new(14, 2)]);
        assert!(arriving_words("trim this", "trim").is_empty());
        assert_eq!(arriving_words("", &"word ".repeat(1000)).len(), 6);
        assert_eq!(word_opacity(0., 0), 0.);
        assert_eq!(word_opacity(0.17, 0), 0.5);
        assert!(word_opacity(0.17, 1) < word_opacity(0.17, 0));
        assert_eq!(word_opacity(0.57, 5), 1.);
    }
    #[test]
    fn hover_includes_the_cutout_and_the_path_to_activity() {
        let a = Anchor { x:720., y:904., neck:160., depth:28. };
        for (x,y) in [(720.,932.),(642.,921.),(799.,902.),(720.,895.)] {
            assert!(a.hovered(x,y,(0.,0.)));
        }
        assert!(!a.hovered(840.,925.,(0.,0.)));
        assert!(!a.hovered(720.,880.,(0.,0.)));
        assert!(a.hovered(850.,850.,(300.,50.)));
    }

    #[test]
    fn rim_fits_camera_and_transcript_grows_downward() {
        let anchor = Anchor::new(
            rect(0., 0., 1440., 932.),
            29.,
            28.,
            rect(0., 904., 642., 28.),
            rect(798., 904., 642., 28.),
        );
        assert_eq!((anchor.x, anchor.y, anchor.neck), (720., 904., 160.));
        let frame = anchor.panel();
        assert_eq!(frame.origin.y + frame.size.height, 932.);
        let (w, h) = Face::Dictation.size(64.);
        assert_eq!(anchor.lens_area(w, h), [20., 0., 296., 76.]);
        let (w, h) = Face::Listening.size(64.);
        assert_eq!(anchor.lens_area(w, h), [63., 0., 210., 68.]);
        for height in [64., 152., 260.] {
            let (w, h) = Face::Review.size(height);
            assert_eq!(anchor.lens_area(w, h), [20., 0., 296., height + 12.]);
            let card = anchor.card(height);
            assert_eq!(card.origin.y + height, frame.origin.y + BASE);
            assert_eq!(card.origin.x + 150., anchor.x);
        }
    }

    #[test]
    fn external_display_respects_its_own_origin_and_menu() {
        let empty = rect(0., 0., 0., 0.);
        let anchor = Anchor::new(rect(-1920., -200., 1920., 1080.), 24., 0., empty, empty);
        assert_eq!((anchor.x, anchor.y, anchor.depth), (-960., 856., 0.));
        assert_eq!(anchor.card(64.).origin.y, 792.);
        assert_eq!(anchor.lens_area(300., 50.), [20., 0., 296., 48.]);
    }

    #[test]
    fn only_active_capture_has_a_meter_and_hide_collapses_the_result() {
        assert_eq!(Face::Idle.size(64.), (0., 0.));
        assert_eq!(Face::Dictation.size(64.), (300., 50.));
        assert_eq!(Face::Listening.size(64.), (214., 42.));
        assert_eq!(Face::Review.size(152.), (300., 138.));
        let mut s = Status::default();
        for phase in ["idle", "arming", "loading", "success"] {
            s.phase = phase.into();
            assert_eq!(Face::of(&s, false), Face::Idle);
        }
        s.phase = "recording".into();
        assert_eq!(Face::of(&s, true), Face::Dictation);
        for phase in ["transcribing", "cleaning", "delivering", "success", "error"] {
            s.phase = phase.into();
            let face = Face::of(&s, true);
            assert!(face.card() && !face.microphone());
        }
        s.ambient = true;
        s.ambient_capturing = true;
        assert_eq!(Face::of(&s, false), Face::Listening);
        for phase in ["success", "error"] {
            s.phase = phase.into();
            let face = Face::of(&s, true);
            assert!(face.card() && face.microphone());
        }
        s.ambient_capturing = false;
        assert_eq!(Face::of(&s, true), Face::Working);
    }
}
