//! The screen's layout for pen displays: how big everything is, which side the panels dock on, and a compact form that folds them to
//! icons.
//!
//! Barro runs on everything from an 8-inch pen display at 1280 x 800 to a big monitor, and the people at them rest a hand on the glass.
//! So there are four settings, all kept in `layout.json` and all in **View > Screen and pen**:
//!
//! - **Scale**: how large the interface is (Auto reads the screen's own density where the system doesn't, then 100% to 200%).
//! - **Hand**: the panels dock on the side away from the pen hand (right-handed: the left), so the hand never rests on one, and the
//!   axis gizmo and the corner card go to the pen hand's side. Left-handed is the mirror of all of it.
//! - **Compact**: below about 1000 x 640 points (an 8-inch display at 150% is 853 x 533) the panels fold to a rail of named icons, one
//!   panel open at a time, and the top bar's menus fold under one **Menu**. Auto, On or Off.
//! - **Large targets**: taller rows and bigger buttons for a pen's tip (Auto follows compact).
//!
//! Every panel asks the `Dock` for where it goes (`dock(ctx)`), so no panel knows which side it is on. The `Screen` holds what changes
//! as you work (the open panel in compact, the top bar's fit) and is driven once a frame from the app.

use egui::{Align2, Area, Context, Id, Pos2, Rect, Sense, Stroke, Vec2};
use serde::{Deserialize, Serialize};

use crate::theme::{self, pal};

/// The pen hand. The panels dock on the other side.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Hand {
    #[default]
    Right,
    Left,
}

/// A choice that can be left to Barro.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Auto {
    #[default]
    Auto,
    On,
    Off,
}

impl Auto {
    fn words(self) -> &'static str {
        match self {
            Auto::Auto => "Auto",
            Auto::On => "On",
            Auto::Off => "Off",
        }
    }
}

/// What is kept between runs.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(default)]
pub struct Layout {
    /// How large the interface is, 1.0 being the screen's own size; 0 leaves it to the screen (`auto_scale`).
    pub scale: f32,
    pub hand: Hand,
    pub compact: Auto,
    pub large: Auto,
    /// The cards down the side panel, top to bottom, as you've dragged them.
    pub cards: [Card; 4],
}

impl Default for Layout {
    fn default() -> Layout {
        Layout { scale: 0.0, hand: Hand::Right, compact: Auto::Auto, large: Auto::Auto, cards: CARDS }
    }
}

/// The sizes the menu offers.
pub const SCALES: [f32; 7] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

impl Layout {
    fn file() -> Option<std::path::PathBuf> {
        Some(crate::update::config_dir()?.join("layout.json"))
    }

    pub fn load() -> Layout {
        let mut l: Layout = Layout::file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        l.scale = if l.scale == 0.0 { 0.0 } else { l.scale.clamp(0.75, 3.0) };
        if !CARDS.iter().all(|c| l.cards.contains(c)) {
            l.cards = CARDS;
        }
        l
    }

    /// What the window starts with: yours, or (when benching) the plain layout. `BARRO_SCALE=1.5`, `BARRO_HAND=left`,
    /// `BARRO_COMPACT=on|off` and `BARRO_LARGE=on|off` set those for a capture, and are never saved.
    pub fn from_env(bench: bool) -> Layout {
        let mut l = if bench { Layout::default() } else { Layout::load() };
        if let Some(s) = std::env::var("BARRO_SCALE").ok().and_then(|v| v.parse::<f32>().ok()) {
            l.scale = s.clamp(0.75, 3.0);
        }
        if let Ok(h) = std::env::var("BARRO_HAND") {
            l.hand = if h.eq_ignore_ascii_case("left") { Hand::Left } else { Hand::Right };
        }
        let auto = |name: &str| std::env::var(name).ok().map(|v| if v.eq_ignore_ascii_case("on") { Auto::On } else if v.eq_ignore_ascii_case("off") { Auto::Off } else { Auto::Auto });
        if let Some(a) = auto("BARRO_COMPACT") {
            l.compact = a;
        }
        if let Some(a) = auto("BARRO_LARGE") {
            l.large = a;
        }
        l
    }

    /// Saved at once whenever it changes. A failure is only logged.
    pub fn save(&self) {
        let Some(path) = Layout::file() else { return };
        if let Err(e) = crate::io::atomic::write(&path, false, |w| serde_json::to_writer_pretty(w, self).map_err(Into::into)) {
            log::warn!("couldn't save the layout settings: {e:#}");
        }
    }
}

/// The scale to ask egui for (its zoom factor, which multiplies the system's own) so the interface is `want` times the size of one
/// at 96 dpi: with the system already scaling (`native` over 1.25) it is left alone, and otherwise the screen's density gives it,
/// in steps of a quarter, from 1 to 2 (an 8-inch 1280 x 800 display is 190 dpi and comes out at 2: Auto never goes past that,
/// since a pen display's menus at 250% cost more room than they give; ask for more in the menu).
pub fn auto_scale(native: f32, dpi: Option<f32>) -> f32 {
    if native >= 1.25 {
        return 1.0;
    }
    let want = dpi.map_or(1.0, |d| ((d / 96.0) * 4.0).round() / 4.0).clamp(1.0, 2.0);
    (want / native.max(0.5)).max(1.0)
}

/// The screen's dots per inch as the X server has it (its millimetres against its pixels), which on a single pen display is the
/// display's own and on several monitors is the server's 96. None where there is no way to ask.
pub fn screen_dpi() -> Option<f32> {
    #[cfg(target_os = "linux")]
    {
        use x11rb::connection::Connection;
        let (conn, n) = x11rb::connect(None).ok()?;
        let s = conn.setup().roots.get(n)?;
        let (px, mm) = (s.width_in_pixels as f32, s.width_in_millimeters as f32);
        return (mm > 20.0).then(|| px / mm * 25.4);
    }
    #[allow(unreachable_code)]
    None
}

/// Whether the panels fold to icons, for a window `points` across and down.
pub fn is_compact(pref: Auto, points: Vec2) -> bool {
    match pref {
        Auto::On => true,
        Auto::Off => false,
        Auto::Auto => points.x < COMPACT_BELOW.x || points.y < COMPACT_BELOW.y,
    }
}

/// A window smaller than this, in points, in either way, is compact on Auto.
pub const COMPACT_BELOW: Vec2 = Vec2::new(1000.0, 640.0);

/// How wide the brush panel and its frame are, and the stack of Objects, Layers and Pictures.
pub const TOOLS_W: f32 = 182.0;
const GAP: f32 = 12.0;
const EDGE: f32 = 16.0;
/// The rail's width in compact.
pub const RAIL_W: f32 = 64.0;
/// The width inside a card of the Objects, Layers and Pictures stack (room for its row of buttons).
pub const CARD_W: f32 = 278.0;
/// The Layers side panel's width (out of compact): a card and its frame, and room round it.
pub const SIDE_W: f32 = CARD_W + 18.0 + 2.0 * SIDE_PAD;
/// The room round the cards in the side panel.
const SIDE_PAD: f32 = 10.0;

/// The Layers side panel's place this frame, docked down the side the brushes leave (the pen hand's), when it is shown: set by the
/// app as it draws it, read by the Objects, Layers and Pictures panels to stack down it.
pub fn set_side(ctx: &Context, side: Option<Rect>) {
    ctx.data_mut(|d| d.insert_temp(Id::NULL.with("layers side"), side));
}

pub fn side(ctx: &Context) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<Option<Rect>>(Id::NULL.with("layers side"))).flatten()
}

/// Where a panel of the Objects, Layers and Pictures stack goes, with `lift` the stack before it (30 points and the panels above it,
/// with their gaps): down the Layers side panel from its top, or, in compact, its flyout beside the rail.
pub fn stack_pos(ctx: &Context, vp: Rect, lift: f32) -> (Align2, Pos2) {
    match side(ctx) {
        Some(r) => (Align2::LEFT_TOP, Pos2::new(r.min.x + SIDE_PAD, r.min.y + SIDE_PAD + (lift - 30.0).max(0.0))),
        None => dock(ctx).stack_pos(vp, lift),
    }
}

/// A card of the stack down the side panel. Their order is yours: drag one by its header to move it.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Card {
    Objects,
    Layers,
    Pictures,
    History,
}

/// The cards as they first come, top to bottom.
pub const CARDS: [Card; 4] = [Card::Objects, Card::Layers, Card::Pictures, Card::History];

/// A card's header being dragged: the pointer's height where it was pressed and now, and whether it has let go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardDrag {
    pub card: Card,
    pub from: f32,
    pub y: f32,
    pub done: bool,
}

fn drag_id() -> Id {
    Id::NULL.with("card drag")
}

/// Called by each card with its header's response, so a drag on a header down the side panel moves the card (a click still folds
/// it). In compact there's one card at a time, so nothing to move.
pub fn card_drag(ctx: &Context, card: Card, head: &egui::Response) {
    if side(ctx).is_none() {
        return;
    }
    let Some(y) = head.interact_pointer_pos().or(ctx.input(|i| i.pointer.latest_pos())).map(|p| p.y) else { return };
    let now = ctx.data(|d| d.get_temp::<CardDrag>(drag_id()));
    let drag = if head.drag_started() {
        let from = ctx.input(|i| i.pointer.press_origin()).map_or(y, |p| p.y);
        Some(CardDrag { card, from, y, done: false })
    } else if head.dragged() {
        now.filter(|d| d.card == card).map(|d| CardDrag { y, ..d })
    } else if head.drag_stopped() {
        now.filter(|d| d.card == card).map(|d| CardDrag { y, done: true, ..d })
    } else {
        return;
    };
    if head.dragged() {
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    }
    ctx.data_mut(|d| match drag {
        Some(dr) => {
            d.insert_temp(drag_id(), dr);
        }
        None => d.remove::<CardDrag>(drag_id()),
    });
}

/// Said after a card header's tooltip: down the side panel, that it can be dragged.
pub fn move_hint(ctx: &Context) -> &'static str {
    if side(ctx).is_some() { ". Drag the header up or down to move the card" } else { "" }
}

/// The drag under way (or just let go), for the app to lay the stack out by; `clear` once a let-go has been taken.
pub fn card_drag_now(ctx: &Context) -> Option<CardDrag> {
    ctx.data(|d| d.get_temp::<CardDrag>(drag_id()))
}

pub fn card_drag_clear(ctx: &Context) {
    ctx.data_mut(|d| d.remove::<CardDrag>(drag_id()));
}

/// The space between cards.
const CARD_GAP: f32 = 10.0;
/// How far down a card its header's middle is (the frame's margin and half the header).
const HEAD_MID: f32 = 22.0;

/// Where each card goes down the stack (its lift: 30 and what's above it, as [`stack_pos`] takes), indexed by `Card as usize`, from
/// the order, the cards' heights last frame (by card too; 0 for one not shown) and a drag under way (the card and the lift it has been
/// dragged to). The dragged card follows the pointer and the others close up round the place it would drop into, which is the order
/// returned with the lifts.
pub fn stack_lifts(order: [Card; 4], heights: [f32; 4], drag: Option<(Card, f32)>) -> ([f32; 4], [Card; 4]) {
    let mut order = order;
    if let Some((card, lift)) = drag {
        // Without the dragged card, the others packed; it goes before the first whose middle is below its header (what the pointer
        // holds: its middle would put a tall card in the wrong place).
        let middle = lift + HEAD_MID;
        let rest: Vec<Card> = order.iter().copied().filter(|&c| c != card).collect();
        let mut at = 30.0;
        let mut slot = rest.len();
        for (i, &c) in rest.iter().enumerate() {
            let h = heights[c as usize];
            if at + h / 2.0 > middle {
                slot = i;
                break;
            }
            at += h + CARD_GAP;
        }
        let mut new = rest;
        new.insert(slot, card);
        order = [new[0], new[1], new[2], new[3]];
    }
    let mut lifts = [0.0; 4];
    let mut at = 30.0;
    for c in order {
        lifts[c as usize] = at;
        at += heights[c as usize] + CARD_GAP;
    }
    if let Some((card, lift)) = drag {
        lifts[card as usize] = lift.max(30.0);
    }
    (lifts, order)
}

/// How far in from the window's right edge something anchored there has to sit to stay clear of the Layers side panel.
pub fn right_in(ctx: &Context) -> f32 {
    let d = dock(ctx);
    if side(ctx).is_some() && d.left { SIDE_W } else { 0.0 }
}

/// Where the panels dock. Copied into egui's memory each frame (`Screen::begin`) and read by every panel through `dock(ctx)`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Dock {
    /// The panels dock on the left (the pen hand is the right).
    pub left: bool,
    pub compact: bool,
    pub large: bool,
}

impl Default for Dock {
    fn default() -> Dock {
        Dock { left: true, compact: false, large: false }
    }
}

/// What the panels read.
pub fn dock(ctx: &Context) -> Dock {
    ctx.data(|d| d.get_temp::<Dock>(Id::NULL.with("dock"))).unwrap_or_default()
}

impl Dock {
    /// How far in from the docked edge the panels start: the rail, in compact.
    pub fn rail(&self) -> f32 {
        if self.compact { RAIL_W + 8.0 } else { 0.0 }
    }

    /// The height of a brush row and of the buttons of a panel.
    pub fn row(&self) -> f32 {
        if self.large { 34.0 } else { 25.0 }
    }

    /// The pivot and position that put a box `col` columns of `widths` in from the docked edge, `y` down from the view's top.
    fn at(&self, vp: Rect, x_in: f32, top: Option<f32>, bottom: Option<f32>) -> (Align2, Pos2) {
        let x = if self.left { vp.min.x + x_in } else { vp.max.x - x_in };
        match (top, bottom) {
            (Some(y), _) => (if self.left { Align2::LEFT_TOP } else { Align2::RIGHT_TOP }, Pos2::new(x, vp.min.y + y)),
            (None, b) => (if self.left { Align2::LEFT_BOTTOM } else { Align2::RIGHT_BOTTOM }, Pos2::new(x, vp.max.y - b.unwrap_or(0.0))),
        }
    }

    /// The brush panel's place: at the top of the docked edge (after the rail).
    pub fn tools_pos(&self, vp: Rect) -> (Align2, Pos2) {
        self.at(vp, EDGE + self.rail(), Some(EDGE), None)
    }

    /// A place under the brush panel, `below` points further down than its top (`tools_pos` with a drop).
    pub fn tools_pos_below(&self, vp: Rect, below: f32) -> (Align2, Pos2) {
        self.at(vp, EDGE + self.rail(), Some(EDGE + below), None)
    }

    /// The Objects, Layers and Pictures stack's place: the second column (the only one in compact), `lift` clear of the bottom.
    pub fn stack_pos(&self, vp: Rect, lift: f32) -> (Align2, Pos2) {
        let x = EDGE + self.rail() + if self.compact { 0.0 } else { TOOLS_W + GAP };
        self.at(vp, x, None, Some(lift))
    }

    /// How far in from the docked edge everything docked reaches, and so where the pills and the history strip start.
    pub fn reach(&self) -> f32 {
        EDGE + self.rail() + if self.compact { 0.0 } else { TOOLS_W + GAP }
    }

    /// Puts a bottom note (a pill, a line of what happened) beside the stack and clear of it, `dy` up from the bottom (negative).
    pub fn note(&self, area: Area, dy: f32) -> Area {
        let x = self.reach();
        if self.left { area.anchor(Align2::LEFT_BOTTOM, [x, dy]) } else { area.anchor(Align2::RIGHT_BOTTOM, [-x, dy]) }
    }

    /// The history strip's offset from the middle of the view: toward the free side, so it sits in the middle of what the panels leave.
    pub fn strip_dx_in(&self, ctx: &Context) -> f32 {
        // The Layers side panel takes its width from one side of the window, so the middle of the view moves by half of it.
        let side = if side(ctx).is_some() { SIDE_W / 2.0 } else { 0.0 };
        self.strip_dx() + if self.left { -side } else { side }
    }

    pub fn strip_dx(&self) -> f32 {
        let d = self.reach() / 2.0;
        if self.left { d } else { -d }
    }

    /// Where the pills start across the view, given how far in the brush panel reaches from the left edge (`tools_right`, from last frame): past the
    /// panels at the left, or, with the panels at the right, past the gizmo that has come to the left.
    pub fn pills_x(&self, tools_right: f32) -> f32 {
        if self.left { tools_right + 12.0 } else { 2.0 * crate::camviews::INSET + 8.0 }
    }

    /// The axis gizmo and the corner card sit on the pen hand's side, the one the panels leave.
    pub fn gizmo_left(&self) -> bool {
        !self.left
    }
}

/// A note beside the docked panels (see `Dock::note`).
pub fn note(ctx: &Context, area: Area, dy: f32) -> Area {
    dock(ctx).note(area, dy)
}

/// The panels that fold to the rail in compact.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flyout {
    Brushes,
    Shape,
    Objects,
    Layers,
    Pictures,
    Tips,
    History,
}

impl Flyout {
    pub const ALL: [Flyout; 7] = [Flyout::Brushes, Flyout::Shape, Flyout::Objects, Flyout::Layers, Flyout::Pictures, Flyout::Tips, Flyout::History];

    pub fn name(self) -> &'static str {
        match self {
            Flyout::Brushes => "Brushes",
            Flyout::Shape => "Falloff",
            Flyout::Objects => "Objects",
            Flyout::Layers => "Layers",
            Flyout::Pictures => "Pictures",
            Flyout::Tips => "Tips",
            Flyout::History => "History",
        }
    }

    fn tip(self) -> &'static str {
        match self {
            Flyout::Brushes => "Every brush, with the one in hand lit",
            Flyout::Shape => "The brush's falloff and tip",
            Flyout::Objects => "The scene's objects",
            Flyout::Layers => "Sculpt layers: displacement you can turn up, down or off",
            Flyout::Pictures => "Reference pictures to model against",
            Flyout::Tips => "Tips and stamps: pictures a brush stamps, and whole horns, ears and bosses",
            Flyout::History => "Scrub back through your steps",
        }
    }
}

/// What changes as you work.
pub struct Screen {
    pub prefs: Layout,
    pub dock: Dock,
    /// The panel open from the rail, in compact.
    pub flyout: Option<Flyout>,
    /// The width the whole top bar wants when it is drawn out in full (measured the last time it was), and whether it is folded now.
    pub bar_need: f32,
    pub bar_folded: bool,
    /// The settings were changed and wait to be saved when the pointer lets go.
    pub dirty: bool,
    /// The rail was clicked or the pointer is over it (so a stroke doesn't begin under it).
    pub over: bool,
    /// The scale in force, for the menu to say what Auto came to.
    pub zoom: f32,
    auto_zoom: Option<f32>,
    /// Where the cards down the side panel go this frame (`stack_lifts`), and where a dragged one was when the drag began.
    pub lifts: [f32; 4],
    lift0: Option<f32>,
}

impl Screen {
    pub fn new(prefs: Layout) -> Screen {
        Screen { prefs, dock: Dock::default(), flyout: None, bar_need: 0.0, bar_folded: false, dirty: false, over: false, zoom: 1.0, auto_zoom: None, lifts: [30.0; 4], lift0: None }
    }

    /// Once a frame, before the cards are drawn: where each goes down the stack, from the order and their `heights` last frame (by
    /// card), with a card being dragged following the pointer. A let-go keeps the order it made.
    pub fn stack(&mut self, ctx: &Context, heights: [f32; 4]) {
        let drag = card_drag_now(ctx).filter(|_| side(ctx).is_some());
        let moving = drag.map(|d| {
            let lift0 = *self.lift0.get_or_insert(self.lifts[d.card as usize]);
            (d.card, lift0 + d.y - d.from)
        });
        let (lifts, order) = stack_lifts(self.prefs.cards, heights, moving);
        self.lifts = lifts;
        match drag {
            Some(d) if d.done => {
                card_drag_clear(ctx);
                self.lift0 = None;
                if order != self.prefs.cards {
                    self.prefs.cards = order;
                    self.dirty = true;
                }
                self.lifts = stack_lifts(order, heights, None).0;
            }
            Some(_) => ctx.request_repaint(),
            None => self.lift0 = None,
        }
    }

    /// Once a frame, first: applies the scale, works out the dock for this window and makes it what every panel reads.
    pub fn begin(&mut self, ctx: &Context) {
        let native = ctx.pixels_per_point() / ctx.zoom_factor();
        let auto = *self.auto_zoom.get_or_insert_with(|| auto_scale(native, screen_dpi()));
        let zoom = if self.prefs.scale > 0.0 { self.prefs.scale / native.max(0.5) } else { auto };
        let zoom = zoom.clamp(0.5, 4.0);
        if (ctx.zoom_factor() - zoom).abs() > 0.005 {
            ctx.set_zoom_factor(zoom);
        }
        self.zoom = zoom * native;
        let size = ctx.content_rect().size();
        let compact = is_compact(self.prefs.compact, size);
        let large = match self.prefs.large {
            Auto::On => true,
            Auto::Off => false,
            Auto::Auto => compact,
        };
        self.dock = Dock { left: self.prefs.hand == Hand::Right, compact, large };
        if !compact {
            self.flyout = None;
        }
        ctx.data_mut(|d| d.insert_temp(Id::NULL.with("dock"), self.dock));
        let step = if large { 38.0 } else { 30.0 };
        // Only when it changes: a style written every frame costs a copy of it every frame.
        if ctx.global_style().spacing.interact_size.y != step {
            ctx.all_styles_mut(|s| {
                s.spacing.interact_size.y = step;
                s.spacing.button_padding.y = if large { 8.0 } else { 6.0 };
            });
        }
    }

    /// Whether the panel `which` is drawn at all now: always out of compact, and in it only the one the rail opened.
    pub fn shows(&self, which: Flyout) -> bool {
        !self.dock.compact || self.flyout == Some(which)
    }

    /// Whether the top bar folds its menus under one Menu: when the bar drawn in full doesn't fit `avail`.
    pub fn bar_fits(&mut self, avail: f32) -> bool {
        // Folded, the full bar isn't measured, so the answer stands until the width allows it again.
        self.bar_folded = self.bar_need > avail;
        !self.bar_folded
    }

    /// The rail of icons down the docked edge, in compact: one per panel, named under its icon, and a button for the quick menu.
    /// Returns true when the quick menu was asked for.
    pub fn rail(&mut self, ctx: &Context, vp: Rect, shape: bool, quick: bool) -> bool {
        self.over = false;
        if !self.dock.compact {
            return false;
        }
        let mut ask = false;
        let (pivot, pos) = self.dock.at(vp, 8.0, Some(8.0), None);
        let item = Vec2::new(RAIL_W - 8.0, if self.dock.large { 58.0 } else { 50.0 });
        let resp = Area::new(Id::NULL.with("panel rail")).order(egui::Order::Foreground).pivot(pivot).fixed_pos(pos).show(ctx, |ui| {
            theme::panel_frame().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.set_width(item.x);
                for f in Flyout::ALL {
                    // A curve has no falloff or tip: the button stays, greyed, and says why.
                    let unavailable = f == Flyout::Shape && !shape;
                    let on = self.flyout == Some(f) && !unavailable;
                    let (rect, r) = ui.allocate_exact_size(item, Sense::click());
                    let r = if unavailable { r.on_hover_text("Falloff and tip: a curve has neither. Pick a brush to use them") } else { r.on_hover_text(format!("{}: {}", f.name(), f.tip())).on_hover_cursor(egui::CursorIcon::PointingHand) };
                    paint_item(ui.painter(), rect, on, r.hovered() && !unavailable, f.name(), unavailable, |p, c, col| icon(p, f, c, col));
                    if r.clicked() && !unavailable {
                        self.flyout = if on { None } else { Some(f) };
                    }
                }
                if quick {
                    ui.add_space(4.0);
                    let (line, _) = ui.allocate_exact_size(Vec2::new(item.x, 1.0), Sense::hover());
                    ui.painter().rect_filled(line, 0.0, pal().panel_line);
                    ui.add_space(2.0);
                    let (rect, r) = ui.allocate_exact_size(item, Sense::click());
                    let r = r.on_hover_text("The quick menu: brushes, size, strength, undo and more, round the pen. Also on the pen's button, or hold ` (backtick)").on_hover_cursor(egui::CursorIcon::PointingHand);
                    paint_item(ui.painter(), rect, false, r.hovered(), "Quick", false, |p, c, col| icon_wheel(p, c, col));
                    ask = r.clicked();
                }
            });
        });
        self.over = resp.response.contains_pointer();
        ask
    }

    /// **View > Screen and pen**: the scale, the hand, compact and large targets. True when something changed.
    pub fn menu(&mut self, ui: &mut egui::Ui) -> bool {
        let before = self.prefs;
        ui.label(egui::RichText::new("Size of everything").font(theme::medium(11.5)).color(pal().text_3));
        ui.horizontal_wrapped(|ui| {
            let auto_says = format!("Auto ({}%)", (self.zoom * 100.0).round());
            if ui.selectable_label(self.prefs.scale == 0.0, auto_says).on_hover_text("The screen's own density: a small, sharp pen display comes out larger than a big monitor").clicked() {
                self.prefs.scale = 0.0;
            }
            for s in SCALES {
                if ui.selectable_label((self.prefs.scale - s).abs() < 0.01, format!("{}%", (s * 100.0).round())).clicked() {
                    self.prefs.scale = s;
                }
            }
        });
        ui.separator();
        ui.label(egui::RichText::new("Pen hand (the panels dock on the other side)").font(theme::medium(11.5)).color(pal().text_3));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.prefs.hand, Hand::Right, "Right").on_hover_text("Panels on the left, the gizmo and corner card on the right");
            ui.selectable_value(&mut self.prefs.hand, Hand::Left, "Left").on_hover_text("Panels on the right, the gizmo and corner card on the left");
        });
        ui.separator();
        for (label, tip, value) in [
            ("Compact panels", "Fold the panels to a rail of icons and the menus under one Menu. Auto does it when the window is under about 1000 by 640 points", &mut self.prefs.compact),
            ("Large targets", "Taller rows and bigger buttons for a pen's tip. Auto follows compact", &mut self.prefs.large),
        ] {
            ui.horizontal(|ui| {
                ui.label(label).on_hover_text(tip);
                for a in [Auto::Auto, Auto::On, Auto::Off] {
                    ui.selectable_value(value, a, a.words());
                }
            });
        }
        if self.prefs != before {
            self.dirty = true;
        }
        self.prefs != before
    }
}

fn paint_item(p: &egui::Painter, rect: Rect, on: bool, hovered: bool, name: &str, dim: bool, draw: impl FnOnce(&egui::Painter, Pos2, egui::Color32)) {
    if on {
        p.rect_filled(rect, 8.0, if hovered { pal().accent_hover } else { pal().accent });
    } else if hovered {
        p.rect_filled(rect, 8.0, pal().hover);
    }
    let col = if on { pal().on_accent } else if dim { pal().text_3 } else { pal().text };
    draw(p, rect.center_top() + Vec2::new(0.0, rect.height() * 0.42 - 6.0), col);
    p.text(rect.center_bottom() - Vec2::new(0.0, 7.0), Align2::CENTER_CENTER, name, theme::medium(10.5), if on { pal().on_accent } else if dim { pal().text_3 } else { pal().text_2 });
}

/// A small picture for each panel, drawn about `c`, 18 points across.
fn icon(p: &egui::Painter, f: Flyout, c: Pos2, col: egui::Color32) {
    let s = Stroke::new(1.6, col);
    let at = |x: f32, y: f32| c + Vec2::new(x, y);
    match f {
        Flyout::Brushes => {
            // A brush: a handle and a tip with a stroke under it.
            p.line_segment([at(5.0, -8.0), at(-3.0, 1.0)], Stroke::new(3.0, col));
            p.circle_filled(at(-5.0, 3.0), 3.4, col);
            p.line_segment([at(-8.0, 8.0), at(7.0, 8.0)], s);
        }
        Flyout::Shape => {
            // A bell: the falloff.
            let pts: Vec<Pos2> = (0..=16).map(|i| {
                let x = -9.0 + i as f32 * 18.0 / 16.0;
                at(x, 7.0 - 14.0 * (-(x * x) / 22.0).exp())
            }).collect();
            p.add(egui::Shape::line(pts, s));
            p.line_segment([at(-9.0, 8.0), at(9.0, 8.0)], Stroke::new(1.0, col));
        }
        Flyout::Objects => {
            // A box seen corner on.
            let h = [at(0.0, -9.0), at(8.0, -4.5), at(8.0, 4.5), at(0.0, 9.0), at(-8.0, 4.5), at(-8.0, -4.5)];
            p.add(egui::Shape::closed_line(h.to_vec(), s));
            p.line_segment([at(0.0, 0.0), at(8.0, -4.5)], Stroke::new(1.2, col));
            p.line_segment([at(0.0, 0.0), at(-8.0, -4.5)], Stroke::new(1.2, col));
            p.line_segment([at(0.0, 0.0), at(0.0, 9.0)], Stroke::new(1.2, col));
        }
        Flyout::Layers => {
            for (i, dy) in [-5.0, 0.0, 5.0].into_iter().enumerate() {
                let pts = vec![at(-9.0, dy), at(0.0, dy - 4.5), at(9.0, dy), at(0.0, dy + 4.5)];
                if i == 2 {
                    p.add(egui::Shape::closed_line(pts, s));
                } else {
                    p.add(egui::Shape::line(vec![at(-9.0, dy + 4.5), at(0.0, dy + 9.0), at(9.0, dy + 4.5)], s));
                }
            }
        }
        Flyout::Pictures => {
            p.rect_stroke(Rect::from_center_size(c, Vec2::new(20.0, 16.0)), 2.0, s, egui::StrokeKind::Inside);
            p.add(egui::Shape::line(vec![at(-8.0, 5.0), at(-3.0, -1.0), at(1.0, 3.0), at(4.0, -2.0), at(8.0, 5.0)], Stroke::new(1.3, col)));
            p.circle_filled(at(4.0, -4.5), 1.8, col);
        }
        Flyout::Tips => {
            // A stamp: a handle over a flat base with a bump pressed beside it.
            p.rect_stroke(Rect::from_center_size(at(0.0, 6.0), Vec2::new(20.0, 5.0)), 1.5, s, egui::StrokeKind::Inside);
            p.line_segment([at(-3.5, 1.0), at(-3.5, -3.0)], Stroke::new(3.0, col));
            p.rect_filled(Rect::from_center_size(at(-3.5, -7.0), Vec2::new(11.0, 4.0)), 2.0, col);
            p.circle_stroke(at(7.0, -2.0), 2.4, Stroke::new(1.3, col));
        }
        Flyout::History => {
            p.circle_stroke(c, 8.5, s);
            p.line_segment([c, at(0.0, -5.0)], s);
            p.line_segment([c, at(4.0, 2.0)], s);
            p.line_segment([at(-10.0, -5.0), at(-8.0, -9.0)], Stroke::new(1.4, col));
        }
    }
}

/// The quick menu's picture: a ring with spokes.
fn icon_wheel(p: &egui::Painter, c: Pos2, col: egui::Color32) {
    let s = Stroke::new(1.6, col);
    p.circle_stroke(c, 9.0, s);
    p.circle_filled(c, 2.2, col);
    for k in 0..4 {
        let a = k as f32 * std::f32::consts::FRAC_PI_2 + std::f32::consts::FRAC_PI_4;
        let d = Vec2::new(a.cos(), a.sin());
        p.line_segment([c + d * 4.5, c + d * 9.0], Stroke::new(1.2, col));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vp() -> Rect {
        Rect::from_min_size(Pos2::new(0.0, 52.0), Vec2::new(1280.0, 748.0))
    }

    #[test]
    fn a_dragged_card_drops_where_its_middle_is_and_the_rest_close_up() {
        let h = [100.0, 60.0, 80.0, 30.0];
        let (lifts, order) = stack_lifts(CARDS, h, None);
        assert_eq!(order, CARDS);
        assert_eq!(lifts, [30.0, 140.0, 210.0, 300.0]);
        // History dragged to the top: it goes first and the others move down under it.
        let (lifts, order) = stack_lifts(CARDS, h, Some((Card::History, 20.0)));
        assert_eq!(order, [Card::History, Card::Objects, Card::Layers, Card::Pictures]);
        assert_eq!(lifts[Card::History as usize], 30.0);
        assert_eq!(lifts[Card::Objects as usize], 70.0);
        // Objects dragged down past Layers' middle but not Pictures': it swaps with Layers.
        let (_, order) = stack_lifts(CARDS, h, Some((Card::Objects, 60.0)));
        assert_eq!(order, [Card::Layers, Card::Objects, Card::Pictures, Card::History]);
        // Dragged past the end, it goes last.
        let (_, order) = stack_lifts(CARDS, h, Some((Card::Objects, 900.0)));
        assert_eq!(order, [Card::Layers, Card::Pictures, Card::History, Card::Objects]);
    }

    #[test]
    fn a_saved_order_missing_a_card_goes_back_to_the_first() {
        let l: Layout = serde_json::from_str(r#"{"cards":["Objects","Objects","Layers","History"]}"#).unwrap();
        assert!(!CARDS.iter().all(|c| l.cards.contains(c)));
        let l: Layout = serde_json::from_str(r#"{"scale":1.0}"#).unwrap();
        assert_eq!(l.cards, CARDS);
    }

    #[test]
    fn a_dense_screen_the_system_does_not_scale_is_scaled_to_its_density() {
        assert_eq!(auto_scale(1.0, Some(96.0)), 1.0);
        assert_eq!(auto_scale(1.0, None), 1.0);
        // An 8-inch 1280 x 800 display is about 190 dpi: twice, and no more.
        assert_eq!(auto_scale(1.0, Some(190.0)), 2.0);
        assert_eq!(auto_scale(1.0, Some(400.0)), 2.0);
        assert_eq!(auto_scale(1.0, Some(144.0)), 1.5);
        // A system that scales already is believed.
        assert_eq!(auto_scale(2.0, Some(220.0)), 1.0);
        assert_eq!(auto_scale(1.5, Some(150.0)), 1.0);
    }

    #[test]
    fn compact_is_for_a_small_window_unless_it_is_asked_for() {
        assert!(is_compact(Auto::Auto, Vec2::new(853.0, 533.0)), "an 8-inch display at 150%");
        assert!(is_compact(Auto::Auto, Vec2::new(1280.0, 600.0)));
        assert!(!is_compact(Auto::Auto, Vec2::new(1280.0, 800.0)));
        assert!(!is_compact(Auto::Auto, Vec2::new(1920.0, 1080.0)));
        assert!(is_compact(Auto::On, Vec2::new(2560.0, 1440.0)));
        assert!(!is_compact(Auto::Off, Vec2::new(600.0, 400.0)));
    }

    #[test]
    fn the_panels_dock_away_from_the_pen_hand() {
        let right = Dock { left: true, compact: false, large: false };
        let left = Dock { left: false, compact: false, large: false };
        let (pr, a) = right.tools_pos(vp());
        let (pl, b) = left.tools_pos(vp());
        assert_eq!((pr, pl), (Align2::LEFT_TOP, Align2::RIGHT_TOP));
        assert_eq!(a.x, 16.0);
        assert_eq!(b.x, 1280.0 - 16.0);
        assert_eq!(a.y, b.y);
        // The gizmo and the card go to the pen hand's side.
        assert!(!right.gizmo_left());
        assert!(left.gizmo_left());
    }

    #[test]
    fn the_stack_goes_down_the_side_panel_and_anything_at_the_right_edge_moves_in() {
        let ctx = Context::default();
        let side = Rect::from_min_size(Pos2::new(1280.0 - SIDE_W, 92.0), Vec2::new(SIDE_W, 700.0));
        set_side(&ctx, Some(side));
        let (pivot, top) = stack_pos(&ctx, vp(), 30.0);
        let (_, next) = stack_pos(&ctx, vp(), 30.0 + 120.0 + 10.0);
        assert_eq!(pivot, Align2::LEFT_TOP);
        assert!(side.contains(top) && top.x + CARD_W + 18.0 <= side.max.x + 0.5);
        assert_eq!(next.y - top.y, 130.0);
        ctx.data_mut(|d| d.insert_temp(Id::NULL.with("dock"), Dock::default()));
        assert_eq!(right_in(&ctx), SIDE_W);
        set_side(&ctx, None);
        assert_eq!(right_in(&ctx), 0.0);
    }

    #[test]
    fn compact_has_one_column_after_the_rail() {
        let d = Dock { left: true, compact: true, large: true };
        let (_, tools) = d.tools_pos(vp());
        let (_, stack) = d.stack_pos(vp(), 30.0);
        assert_eq!(tools.x, stack.x);
        assert!(tools.x >= RAIL_W);
        assert!(d.row() > Dock::default().row());
    }

    #[test]
    fn the_history_strip_sits_in_what_the_panels_leave() {
        let l = Dock { left: true, compact: false, large: false };
        let r = Dock { left: false, compact: false, large: false };
        assert!(l.strip_dx() > 0.0 && r.strip_dx() < 0.0);
        assert_eq!(l.strip_dx(), -r.strip_dx());
    }

    #[test]
    fn the_top_bar_folds_when_its_full_width_is_more_than_there_is() {
        let mut s = Screen::new(Layout::default());
        // Not measured yet: drawn in full, and so measured.
        assert!(s.bar_fits(853.0));
        s.bar_need = 1500.0;
        assert!(!s.bar_fits(1280.0));
        assert!(s.bar_fits(1600.0));
    }

    #[test]
    fn the_settings_survive_a_round_trip_and_an_old_file_is_read() {
        let l = Layout { scale: 1.5, hand: Hand::Left, compact: Auto::On, large: Auto::Off, cards: [Card::History, Card::Objects, Card::Layers, Card::Pictures] };
        let back: Layout = serde_json::from_slice(&serde_json::to_vec(&l).unwrap()).unwrap();
        assert_eq!(l, back);
        // A file with nothing in it, or only some of it, is the plain layout with that much changed.
        let some: Layout = serde_json::from_str(r#"{"hand":"Left"}"#).unwrap();
        assert_eq!(some, Layout { hand: Hand::Left, ..Layout::default() });
    }
}
