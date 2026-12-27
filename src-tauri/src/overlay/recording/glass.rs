use super::{rect, srgb, Anchor, Face, BASE, WIDTH};
use objc2::{define_class, msg_send, rc::Retained, AnyThread, DefinedClass, MainThreadMarker};
use objc2_app_kit::{
    NSAffineTransformNSAppKitAdditions, NSBezierPath, NSCompositingOperation, NSGradient, NSGraphicsContext, NSRectFillUsingOperation,
    NSView,
};
use objc2_foundation::{NSAffineTransform, NSArray, NSPoint, NSRect};
use std::cell::Cell;

const CX: f64 = WIDTH / 2.;

#[derive(Clone, Copy)]
struct Signal {
    anchor: Anchor,
    face: Face,
    height: f64,
    expansion: f64,
    compact: bool,
    phase: f64,
    energy: f64,
}

pub(super) struct Ink {
    rim: Retained<NSGradient>,
    surface: Retained<NSGradient>,
    cyan: Retained<NSGradient>,
    rose: Retained<NSGradient>,
    signal: Cell<Option<Signal>>,
    solid: Cell<bool>,
}

define_class!(
    #[unsafe(super = NSView)]
    #[name = "SelflayerSpeechGlass"]
    #[ivars = Ink]
    pub(super) struct SpeechGlass;

    impl SpeechGlass {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            NSRectFillUsingOperation(dirty, NSCompositingOperation::Clear);
            let ink = self.ivars();
            if let Some(signal) = ink.signal.get() { ink.draw(signal); }
        }
    }
);

fn gradient(stops: &[(u32, f64)]) -> Option<Retained<NSGradient>> {
    let colors: Vec<_> = stops.iter().map(|&(rgb, a)| srgb(rgb, a)).collect();
    NSGradient::initWithColors(NSGradient::alloc(), &NSArray::from_retained_slice(&colors))
}

fn light(g: &NSGradient, x: f64, y: f64, radius: f64) {
    let c = NSPoint::new(x, y);
    g.drawFromCenter_radius_toCenter_radius_options(
        c,
        0.,
        c,
        radius,
        objc2_app_kit::NSGradientDrawingOptions::empty(),
    );
}

impl Signal {
    // A real cutout keeps its static rim. Leave flat menu bars clear when idle.
    fn visible(self) -> bool {
        self.expansion > 0. || self.anchor.depth > 0.
    }

    fn drop(self) -> f64 {
        let height = if self.compact { 42. } else { self.height - 14. };
        2.5 + (height - 2.5) * self.expansion
    }
    // Widen through the menu bar as one surface. The text stays below BASE.
    fn outline(self, inset: f64) -> Retained<NSBezierPath> {
        let p = self.expansion;
        let neck = self.anchor.neck / 2.;
        let target: f64 = if self.compact { 107. } else { 150. };
        let half = neck + (target - neck).max(0.) * p - inset;
        let depth = self.anchor.depth;
        let bottom = self.drop() - inset;
        let r = (if depth > 0. { 9. } else { 2. }) * (1. - p) + 19. * p - inset;
        let r = r.min((depth + bottom) / 2.).max(0.5);
        // Clip the upper corners beyond the display and round only the lower pair.
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            rect(CX - half, BASE - bottom, 2. * half, depth + bottom + r + 4.),
            r,
            r,
        )
    }
}

impl Ink {
    fn draw(&self, s: Signal) {
        if !s.visible() {
            return;
        }
        let edge = s.outline(0.);
        let p = s.expansion;
        let bottom = BASE - s.drop();
        let solid = self.solid.get();
        if !solid && p > 0. {
            for (width, alpha) in [(12., 0.028), (7., 0.06), (4., 0.12)] {
                srgb(0x9D83FF, alpha * (0.55 + p + s.energy)).setStroke();
                edge.setLineWidth(width);
                edge.stroke();
            }
        }
        if s.face == Face::Error {
            srgb(0xFF8AA9, 1.).setFill();
            edge.fill();
        } else {
            self.rim.drawInBezierPath_angle(&edge, 0.);
        }
        let inside = s.outline(if solid { 1.8 } else { 1. + s.energy * 0.65 });
        srgb(0x030409, 1.).setFill();
        inside.fill();
        if p < 0.02 {
            return;
        }
        NSGraphicsContext::saveGraphicsState_class();
        inside.addClip();
        self.surface.drawInBezierPath_angle(&inside, 90.);
        let t = s.phase;
        let e = s.energy;
        if !solid {
            if s.drop() > 50. {
                // Opposite washes follow the full glass height, leaving the text centre dark.
                let span = s.anchor.depth + s.drop();
                let transform = NSAffineTransform::transform();
                transform.translateXBy_yBy(CX, bottom + span / 2.);
                transform.scaleXBy_yBy(1., span / 100.);
                NSGraphicsContext::saveGraphicsState_class();
                transform.concat();
                let x = 147. + 16. * (t * 0.83).cos();
                let y = 29. * (t * 0.87).sin();
                light(&self.cyan, -x, y, 119.);
                light(&self.rose, x, -y, 119.);
                NSGraphicsContext::restoreGraphicsState_class();
            } else {
                let drift = if matches!(s.face, Face::Review | Face::Working) {
                    100. * (t * 0.87).sin()
                } else {
                    27. * t.sin() - 54.
                };
                light(&self.cyan, CX + drift, bottom - 28., 74. + e * 29.);
                light(&self.rose, CX - drift, bottom - 33., 84. + e * 26.);
            }
        }
        if s.face == Face::Review {
            let x = CX + 100. * (t * 0.87).sin();
            srgb(0xADFAFF, 0.95).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                rect(x - 10., bottom + 3., 20., 1.5),
                0.75,
                0.75,
            )
            .fill();
        }
        if s.face == Face::Working && p > 0.68 {
            for i in -1..=1 {
                let index = f64::from(i);
                srgb(0xb9e9ff, 0.66 + 0.34 * (t * 2. - index * 1.3).sin()).setFill();
                NSBezierPath::bezierPathWithOvalInRect(rect(
                    CX + 79. + index * 6.,
                    BASE - 23.,
                    4.,
                    4.,
                ))
                .fill();
            }
        }
        if s.face.microphone() && p > 0.68 {
            let center = if s.compact { CX + 78. } else { CX + 124. };
            let y = BASE - s.drop() / 2.;
            for i in -3..=3 {
                let u = f64::from(i);
                let wave = 0.5 + 0.5 * (t * 2.5 + u * 1.14).sin();
                let h = 3. + (4. + 20. * e) * (1. - u.abs() * 0.16) * (0.27 + 0.73 * wave);
                let bar = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    rect(center + 4. * u - 1.2, y - h / 2., 2.4, h),
                    1.2,
                    1.2,
                );
                srgb(
                    [
                        0x65EFFF, 0x8BDFFF, 0xB7D2FF, 0xECE8FF, 0xD8A6FF, 0xFF86E7, 0xFF75AE,
                    ][(i + 3) as usize],
                    1.,
                )
                .setFill();
                bar.fill();
            }
            let x = center + 17.;
            srgb(0xFF6088, 1.).setFill();
            NSBezierPath::bezierPathWithOvalInRect(rect(x - 2.5, y - 2.5, 5., 5.)).fill();
        }
        NSGraphicsContext::restoreGraphicsState_class();
    }
}

impl SpeechGlass {
    pub(super) fn new(mtm: MainThreadMarker, frame: NSRect) -> Option<Retained<Self>> {
        let view = mtm.alloc::<Self>().set_ivars(Ink {
            rim: gradient(&[
                (0x61EEFF, 1.),
                (0x8888FF, 1.),
                (0xDBB5FF, 1.),
                (0xFF80D4, 1.),
            ])?,
            surface: gradient(&[(0x171831, 1.), (0x090B16, 1.), (0x020205, 1.)])?,
            cyan: gradient(&[(0x46EDFF, 0.60), (0x396AFC, 0.24), (0x4641FE, 0.)])?,
            rose: gradient(&[(0xFF70D3, 0.59), (0xBB4FFF, 0.23), (0x7D32FD, 0.)])?,
            signal: Cell::new(None),
            solid: Cell::new(false),
        });
        Some(unsafe { msg_send![super(view), initWithFrame: frame] })
    }
    pub(super) fn set_solid(&self, solid: bool) {
        self.ivars().solid.set(solid);
    }
    pub(super) fn set_signal(
        &self,
        anchor: Anchor,
        face: Face,
        height: f64,
        expansion: f64,
        phase: f64,
        energy: f64,
    ) {
        let previous = self.ivars().signal.get();
        let collapsing = previous.filter(|_| face == Face::Idle && expansion > 0.);
        let next = Signal {
            compact: collapsing.map_or(face.compact(), |s| {
                s.compact
            }),
            anchor,
            face,
            height: collapsing.map_or(height, |s| s.height),
            expansion,
            phase,
            energy,
        };
        self.ivars().signal.set(Some(next));
        let bottom = BASE - previous.map_or(0., Signal::drop).max(next.drop()) - 9.;
        self.setNeedsDisplayInRect(rect(0., bottom, WIDTH, BASE + anchor.depth - bottom));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(face: Face) -> Signal {
        Signal {
            anchor: Anchor {
                x: 720.,
                y: 904.,
                neck: 160.,
                depth: 28.,
            },
            face,
            height: 64.,
            expansion: 0.,
            compact: false,
            phase: 0.,
            energy: 0.,
        }
    }

    #[test]
    fn idle_rim_only_surrounds_physical_cutouts() {
        let mut s = signal(Face::Idle);
        assert!(s.visible());
        assert!(s.outline(0.).containsPoint(NSPoint::new(CX, BASE - 2.)));
        assert!(!s.outline(1.).containsPoint(NSPoint::new(CX, BASE - 2.)));
        s.anchor.depth = 0.;
        assert!(!s.visible());
        s.expansion = 0.5;
        assert!(s.visible());
    }

    #[test]
    fn sides_expand_across_the_menu_bar_and_caption_together() {
        let mut s = signal(Face::Dictation);
        for compact in [true, false] {
            s.compact = compact;
            for progress in [0., 0.5, 1.] {
                s.expansion = progress;
                let path = s.outline(0.);
                let half = 80. + progress * if compact { 27. } else { 70. };
                for side in [-1., 1.] {
                    let inside = CX + side * (half - 1.);
                    assert!(path.containsPoint(NSPoint::new(inside, BASE + 14.)));
                    assert!(!path.containsPoint(NSPoint::new(CX + side * (half + 1.), BASE + 14.)));
                    if progress > 0. {
                        assert!(path.containsPoint(NSPoint::new(inside, BASE - 5.)));
                    }
                }
            }
        }
    }
}
