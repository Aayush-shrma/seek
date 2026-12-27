//! The glass behind the bar: live blur of what's underneath, tint, rim and shadow, drawn by Windows' own compositor.
//! It is a click-through window that owns the bar's window, so it always sits right below it; the page on top is
//! see-through and only draws text and icons. The compositor runs the springs at the screen's refresh rate.
//! `ui/motion.js` is the one place that knows where a spring is, and runs the same one on the page.
//!
//! The way the glass is put together (every part an expression of one set of numbers) and the motion values come from
//! Smooth's `compose` and `motion` crates, used under the MIT licence: Copyright (c) 2026 Smooth contributors.
//! Their notice is in THIRD-PARTY.md. The rest of Smooth is GPL-3.0: don't copy from it.
//!
//! Everything here belongs to the main thread.

use serde::Deserialize;
use std::cell::RefCell;
use std::time::Duration;
use windows::core::{h, w, Interface, Result, HSTRING};
use windows::Foundation::{IReference, PropertyValue, TimeSpan};
use windows::System::DispatcherQueueController;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;
use windows::UI::ViewManagement::UISettings;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::{CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Vector2, Vector3};

/// Room around the bar for its shadow, in px at 100%.
const MARGIN: f32 = 56.0;
/// Layers of the shadow.
const SHADES: usize = 16;
/// How long closing takes.
const OUT: Duration = Duration::from_millis(110);

/// A spring the page has started, in its px: from where, how fast (px/s), angular frequency (rad/s), damping ratio.
#[derive(Deserialize, Clone, Copy)]
pub struct Spring {
    pub from: f32,
    pub speed: f32,
    pub omega: f32,
    pub zeta: f32,
}

struct Glass {
    hwnd: HWND,
    c: Compositor,
    /// w, h: the size of the bar; r: its corner radius; m: the margin. All in physical px.
    g: CompositionPropertySet,
    root: ContainerVisual,
    backdrop: SpriteVisual,
    tint: SpriteVisual,
    rim: CompositionSpriteShape,
    canvases: [Visual; 3],
    /// From the theme: background, light, corner radius in page px.
    look: ((u8, u8, u8), bool, f32),
    ui: UISettings,
    /// Windows 10 can't blur what's behind a window like this.
    blur: bool,
    shown: bool,
    _target: DesktopWindowTarget,
    _queue: Option<DispatcherQueueController>,
}

// Leaked, so nothing is released at exit: the compositor's threads are gone by then and releasing it crashes.
thread_local!(static GLASS: RefCell<Option<&'static mut Glass>> = const { RefCell::new(None) });

/// Does nothing if there is no glass; what goes wrong in it is never worth more than a missing effect.
fn with(f: impl FnOnce(&mut Glass) -> Result<()>) {
    GLASS.with_borrow_mut(|g| {
        if let Some(Err(e)) = g.as_deref_mut().map(f) {
            eprintln!("glass: {e}");
        }
    });
}

/// Put glass behind `bar`. False: not possible here, the page draws its own background then.
pub fn init(bar: isize) -> bool {
    match Glass::new(HWND(bar as _)) {
        Ok(g) => GLASS.set(Some(Box::leak(Box::new(g)))),
        Err(e) => eprintln!("glass: {e}"),
    }
    ready()
}

pub fn ready() -> bool {
    GLASS.with_borrow(|g| g.is_some())
}

pub fn style(bg: (u8, u8, u8), light: bool, radius: f32) {
    with(|g| {
        g.look = (bg, light, radius);
        g.dress()
    });
}

/// Appear with the bar's top left corner at `x`, `y`. `px`: physical px per page px; `scale`: of the monitor.
pub fn show(x: i32, y: i32, width: f32, height: f32, px: f32, scale: f32, moving: bool) {
    with(|g| {
        let m = (MARGIN * scale).round();
        let (w, h) = (width + 2.0 * m, 760.0 * scale + 2.0 * m);
        g.shown = true;
        g.dress()?; // Windows' transparency switch may have changed
        for (name, v) in [(h!("m"), m), (h!("w"), width), (h!("r"), g.look.2 * px)] {
            g.g.InsertScalar(name, v)?;
        }
        put(&g.g, h!("h"), height)?;
        for v in &g.canvases {
            v.SetSize(Vector2 { x: w, y: h })?;
        }
        g.root.SetCenterPoint(Vector3 { x: w / 2.0, y: m + 26.0 * px, z: 0.0 })?; // = transform-origin of .box
        unsafe {
            let _ = KillTimer(Some(g.hwnd), 1);
            SetWindowPos(g.hwnd, None, x - m as i32, y - m as i32, w as i32, h as i32, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW)?;
        }
        if !moving {
            return [h!("Opacity"), h!("Scale.X"), h!("Scale.Y")].iter().try_for_each(|n| put(&g.root, n, 1.0));
        }
        fade(&g.root, Some(0.0), 1.0, h!("Opacity"), Duration::from_millis(150))?;
        let pop = Spring { from: 0.93, speed: 0.0, omega: 23.0, zeta: 0.62 }; // = POP in motion.js
        [h!("Scale.X"), h!("Scale.Y")].iter().try_for_each(|n| run(&g.root, n, pop, 1.0))
    });
}

pub fn hide(moving: bool) {
    with(|g| {
        if !std::mem::take(&mut g.shown) {
            return Ok(());
        }
        if !moving {
            let _ = unsafe { ShowWindow(g.hwnd, SW_HIDE) };
            return Ok(());
        }
        unsafe { SetTimer(Some(g.hwnd), 1, OUT.as_millis() as u32 + 20, None) };
        fade(&g.root, None, 0.0, h!("Opacity"), OUT)?;
        [h!("Scale.X"), h!("Scale.Y")].iter().try_for_each(|n| fade(&g.root, None, 0.96, n, OUT))
    });
}

/// Head for a height, in physical px. Without a spring, be there at once.
pub fn height(to: f32, px: f32, spring: Option<Spring>) {
    with(|g| match spring.filter(|_| g.shown) {
        Some(s) => run(&g.g, h!("h"), Spring { from: s.from * px, speed: s.speed * px, ..s }, to),
        None => put(&g.g, h!("h"), to),
    });
}

impl Glass {
    fn new(bar: HWND) -> Result<Glass> {
        unsafe {
            // the compositor needs a dispatcher queue on its thread; if there is one already, this fails and that one is used
            let opts = DispatcherQueueOptions { dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_NONE };
            let queue = CreateDispatcherQueueController(opts).ok();
            let c = Compositor::new()?;

            let class = WNDCLASSW { lpfnWndProc: Some(wndproc), lpszClassName: w!("SeekGlass"), ..Default::default() };
            RegisterClassW(&class);
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT;
            let hwnd = CreateWindowExW(ex, w!("SeekGlass"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, None, None)?;
            let on: i32 = 1;
            let blur = DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, 4).is_ok();
            let target = c.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, false)?;

            let g = c.CreatePropertySet()?;
            for n in [h!("w"), h!("h"), h!("r"), h!("m")] {
                g.InsertScalar(n, 1.0)?;
            }
            let expr = |e: &str| -> Result<ExpressionAnimation> {
                let x = c.CreateExpressionAnimationWithExpression(&HSTRING::from(e))?;
                x.SetReferenceParameter(h!("g"), &g)?;
                Ok(x)
            };
            // the bar's outline, `inset` px smaller on every side and `down` px lower; both can be formulas
            let outline = |inset: &str, down: &str| -> Result<CompositionRoundedRectangleGeometry> {
                let o = c.CreateRoundedRectangleGeometry()?;
                o.StartAnimation(h!("Offset"), &expr(&format!("Vector2(g.m + {inset}, g.m + {inset} + {down})"))?)?;
                o.StartAnimation(h!("Size"), &expr(&format!("Vector2(Max(g.w - 2 * {inset}, 0), Max(g.h - 2 * {inset}, 0))"))?)?;
                o.StartAnimation(h!("CornerRadius"), &expr(&format!("Vector2(Max(Min(g.r, g.h / 2) - {inset}, 0), Max(Min(g.r, g.h / 2) - {inset}, 0))"))?)?;
                Ok(o)
            };

            let root = c.CreateContainerVisual()?;
            target.SetRoot(&root)?;

            // the shadow: faint shapes on top of each other, closer together near the bar. A DropShadow on a LayerVisual
            // looks simpler, but Windows drew it some 30 px too high.
            let shade = c.CreateShapeVisual()?;
            for i in (0..SHADES).rev() {
                let out = 0.75 * (i as f32 / SHADES as f32).powf(1.7);
                let s = c.CreateSpriteShapeWithGeometry(&outline(&format!("(-{out} * g.m)"), "0.12 * g.m")?)?;
                s.SetFillBrush(&c.CreateColorBrushWithColor(color((0, 0, 0), 0.03))?)?;
                shade.Shapes()?.Append(&s)?;
            }

            let pane = c.CreateContainerVisual()?;
            pane.SetClip(&c.CreateGeometricClipWithGeometry(&outline("0", "0")?)?)?;
            let (backdrop, tint) = (c.CreateSpriteVisual()?, c.CreateSpriteVisual()?);
            for v in [&backdrop, &tint] {
                v.StartAnimation(h!("Offset"), &expr("Vector3(g.m, g.m, 0)")?)?;
                v.StartAnimation(h!("Size"), &expr("Vector2(g.w, g.h)")?)?;
                pane.Children()?.InsertAtTop(v)?;
            }

            let edge = c.CreateShapeVisual()?;
            let rim = c.CreateSpriteShapeWithGeometry(&outline("0.5", "0")?)?;
            rim.SetStrokeThickness(1.0)?;
            edge.Shapes()?.Append(&rim)?;

            let kids = root.Children()?;
            kids.InsertAtTop(&shade)?;
            kids.InsertAtTop(&pane)?;
            kids.InsertAtTop(&edge)?;

            // an owned window is always above its owner
            SetWindowLongPtrW(bar, GWLP_HWNDPARENT, hwnd.0 as isize);
            let canvases = [shade.cast()?, pane.cast()?, edge.cast()?];
            let me = Glass { hwnd, c, g, root, backdrop, tint, rim, canvases, look: ((32, 32, 32), false, 26.0), ui: UISettings::new()?, blur, shown: false, _target: target, _queue: queue };
            me.dress()?;
            Ok(me)
        }
    }

    /// Colours of the theme. Solid on Windows 10, and if transparency effects are off in Windows' settings.
    fn dress(&self) -> Result<()> {
        let (bg, light, _) = self.look;
        let clear = self.blur && self.ui.AdvancedEffectsEnabled().unwrap_or(true);
        if clear {
            self.backdrop.SetBrush(&self.c.CreateHostBackdropBrush()?)?;
        } else {
            self.backdrop.SetBrush(&self.c.CreateColorBrushWithColor(color(bg, 1.0))?)?;
        }
        // white glass needs more body than black, or a dark wallpaper makes it look dirty
        let (top, bottom) = if light { (0.80, 0.86) } else { (0.76, 0.84) };
        self.tint.SetBrush(&self.gradient(color(bg, top), color(bg, bottom))?)?;
        let rim = if light { 0.7 } else { 0.2 };
        self.rim.SetStrokeBrush(&self.gradient(color((255, 255, 255), rim), color((255, 255, 255), rim * 0.35))?)
    }

    fn gradient(&self, top: windows::UI::Color, bottom: windows::UI::Color) -> Result<CompositionLinearGradientBrush> {
        let b = self.c.CreateLinearGradientBrush()?;
        b.SetEndPoint(Vector2 { x: 0.0, y: 1.0 })?;
        for (at, col) in [(0.0, top), (1.0, bottom)] {
            b.ColorStops()?.Append(&self.c.CreateColorGradientStopWithOffsetAndColor(at, col)?)?;
        }
        Ok(b)
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_TIMER { // it has faded out
            let _ = KillTimer(Some(h), 1);
            let _ = ShowWindow(h, SW_HIDE);
            return LRESULT(0);
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}

fn color((r, g, b): (u8, u8, u8), a: f32) -> windows::UI::Color {
    windows::UI::Color { A: (a * 255.0).round() as u8, R: r, G: g, B: b }
}

fn single(v: f32) -> Result<IReference<f32>> {
    PropertyValue::CreateSingle(v)?.cast()
}

fn span(d: Duration) -> TimeSpan {
    TimeSpan { duration: (d.as_nanos() / 100) as i64 }
}

fn run(o: &impl Interface, name: &HSTRING, s: Spring, to: f32) -> Result<()> {
    if s.from == to && s.speed == 0.0 {
        return put(o, name, to); // a spring with nowhere to go doesn't start, and leaves the old animation running
    }
    let o: CompositionObject = o.cast()?;
    let a = o.Compositor()?.CreateSpringScalarAnimation()?;
    a.SetDampingRatio(s.zeta)?;
    a.SetPeriod(span(Duration::from_secs_f32(1.0 / s.omega.max(1.0))))?; // not the time of one swing, whatever the docs say
    a.SetInitialValue(&single(s.from)?)?;
    a.SetInitialVelocity(s.speed)?;
    a.SetFinalValue(&single(to)?)?;
    o.StartAnimation(name, &a)
}

fn fade(o: &impl Interface, from: Option<f32>, to: f32, name: &HSTRING, time: Duration) -> Result<()> {
    let o: CompositionObject = o.cast()?;
    let c = o.Compositor()?;
    let a = c.CreateScalarKeyFrameAnimation()?;
    if let Some(f) = from {
        a.InsertKeyFrame(0.0, f)?;
    }
    a.InsertKeyFrameWithEasingFunction(1.0, to, &c.CreateCubicBezierEasingFunction(Vector2 { x: 0.16, y: 1.0 }, Vector2 { x: 0.3, y: 1.0 })?)?;
    a.SetDuration(span(time))?;
    o.StartAnimation(name, &a)
}

/// At once. An animation of a millisecond, because setting a value that was animated before can get lost.
fn put(o: &impl Interface, name: &HSTRING, v: f32) -> Result<()> {
    fade(o, Some(v), v, name, Duration::from_millis(1))
}
