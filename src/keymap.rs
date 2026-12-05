//! Every key, number pad key, pen barrel button and tablet key in one table.
//!
//! Each thing Barro can do on a press is an [`Action`] with one record in [`defs`]: its name, its group, the
//! keys it comes with, whether it is a press or something you hold, and the words you might search for it by.
//! Everything that shows or reads a key comes from that record: the key editor (`keysui.rs`), the keys beside
//! the brushes, the hover words, the README's key table, and the shortcut code itself, so a key you change
//! is the key every tip names, and a key the README names is a key that works (the tests at the foot read the
//! README against this table).
//!
//! What you change is saved in `keys.json` in the config folder, and only the actions you changed are
//! in it, so a key that a later version gives an action reaches you unless you chose another.
//!
//! A key matches exactly: **Shift+M** is not **M** with a bit more, so each has its own row. Number pad keys are
//! told from the number row by where they sit on the keyboard (`numpad.rs`).

use crate::brush::Tool;
use crate::navpreset::Preset;
use egui::Key;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::{OnceLock, RwLock};

/// The modifier keys held with a key. `ctrl` is Command on a Mac.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Mods {
    pub const NONE: Mods = Mods { ctrl: false, shift: false, alt: false };
    pub const CTRL: Mods = Mods { ctrl: true, shift: false, alt: false };
    pub const SHIFT: Mods = Mods { ctrl: false, shift: true, alt: false };
    pub const ALT: Mods = Mods { ctrl: false, shift: false, alt: true };
    pub const CTRL_SHIFT: Mods = Mods { ctrl: true, shift: true, alt: false };
    pub const CTRL_SHIFT_ALT: Mods = Mods { ctrl: true, shift: true, alt: true };

    pub fn of(m: &egui::Modifiers) -> Mods {
        Mods { ctrl: m.command, shift: m.shift, alt: m.alt }
    }

    fn prefix(self) -> String {
        format!("{}{}{}", if self.ctrl { "Ctrl+" } else { "" }, if self.shift { "Shift+" } else { "" }, if self.alt { "Alt+" } else { "" })
    }
}

/// The number pad's keys other than digits, as `Pad` codes 10 and up (the digits are 0 to 9).
const PAD_NAMES: [&str; 16] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", ".", "+", "-", "*", "/", "Enter"];

/// The key a pad key sends egui as well (which a pad press takes away, so the row's key beside it doesn't also act).
pub fn pad_egui_key(pad: u8) -> Option<Key> {
    use Key::*;
    [Some(Num0), Some(Num1), Some(Num2), Some(Num3), Some(Num4), Some(Num5), Some(Num6), Some(Num7), Some(Num8), Some(Num9), Some(Period), Some(Plus), Some(Minus), None, Some(Slash), Some(Enter)].get(pad as usize).copied().flatten()
}

/// Which key: one egui knows, or one of the number pad's.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Code {
    Key(Key),
    Pad(u8),
}

/// A key with the modifiers held for it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Chord {
    pub code: Code,
    pub mods: Mods,
}

impl Chord {
    pub const fn key(key: Key) -> Chord {
        Chord { code: Code::Key(key), mods: Mods::NONE }
    }

    pub const fn with(key: Key, mods: Mods) -> Chord {
        Chord { code: Code::Key(key), mods }
    }

    pub const fn pad(pad: u8, mods: Mods) -> Chord {
        Chord { code: Code::Pad(pad), mods }
    }

    /// What is saved: `Ctrl+Shift+Z`; pad keys are `Pad1`, `Pad.` and so on, so they never read as the row's.
    pub fn text(&self) -> String {
        let code = match self.code {
            Code::Key(k) => k.name().to_string(),
            Code::Pad(p) => format!("Pad{}", PAD_NAMES.get(p as usize).copied().unwrap_or("?")),
        };
        format!("{}{code}", self.mods.prefix())
    }

    /// The reverse of [`Chord::text`].
    pub fn parse(text: &str) -> Option<Chord> {
        let mut mods = Mods::NONE;
        let mut rest = text.trim();
        loop {
            // A bare `+` is the key, so only strip a modifier followed by something.
            let before = rest;
            for (word, set) in [("Ctrl+", 0), ("Shift+", 1), ("Alt+", 2)] {
                if let Some(r) = rest.strip_prefix(word)
                    && !r.is_empty()
                {
                    match set {
                        0 => mods.ctrl = true,
                        1 => mods.shift = true,
                        _ => mods.alt = true,
                    }
                    rest = r;
                }
            }
            if rest == before {
                break;
            }
        }
        if let Some(pad) = rest.strip_prefix("Pad") {
            let p = PAD_NAMES.iter().position(|n| *n == pad)?;
            return Some(Chord::pad(p as u8, mods));
        }
        Some(Chord { code: Code::Key(Key::from_name(rest)?), mods })
    }

    /// What it looks like on a button: `Ctrl+Shift+Z`, `[`, `Numpad 1`.
    pub fn label(&self) -> String {
        let code = match self.code {
            Code::Key(k) => k.symbol_or_name().to_string(),
            Code::Pad(p) => format!("Numpad {}", PAD_NAMES.get(p as usize).copied().unwrap_or("?")),
        };
        format!("{}{code}", self.mods.prefix())
    }

    /// Whether this is a key a person can't give an action: Escape cancels whatever is under way, and Tab and Space belong to the interface's own focus.
    pub fn reserved(&self) -> Option<&'static str> {
        match self.code {
            Code::Key(Key::Escape) => Some("Escape always cancels what you're doing"),
            Code::Key(Key::Tab) => Some("Tab moves between the boxes and buttons"),
            Code::Key(Key::Space) => Some("Space presses the button in hand, and held it moves a picture"),
            _ => None,
        }
    }
}

/// A button on the pen or on the tablet.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum PenButton {
    /// A button on the pen's barrel, counted from the one nearest the tip.
    Barrel(u8),
    /// One of the tablet's own keys (express keys), counted from one.
    Express(u8),
}

impl PenButton {
    pub fn text(&self) -> String {
        match self {
            PenButton::Barrel(n) => format!("Barrel{n}"),
            PenButton::Express(n) => format!("Express{n}"),
        }
    }

    pub fn parse(text: &str) -> Option<PenButton> {
        if let Some(n) = text.strip_prefix("Barrel") {
            return n.parse().ok().filter(|n| (1..=8).contains(n)).map(PenButton::Barrel);
        }
        text.strip_prefix("Express")?.parse().ok().filter(|n| (1..=32).contains(n)).map(PenButton::Express)
    }

    pub fn label(&self) -> String {
        match self {
            PenButton::Barrel(n) => format!("Pen button {n}"),
            PenButton::Express(n) => format!("Tablet key {n}"),
        }
    }
}

/// How an action is asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Once per press.
    Press,
    /// Once per press, and again as the key repeats while held (the brush size).
    Repeat,
    /// For as long as the key is held.
    Hold,
}

/// Everything the keys can ask for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Action {
    Tool(Tool),
    Undo,
    Redo,
    Open,
    Save,
    SaveAs,
    MaskInvert,
    MaskClear,
    HideMasked,
    HideUnmasked,
    ShowAll,
    HideBox,
    HideLasso,
    Gizmo,
    GizmoPose,
    MirrorX,
    LookNext,
    LookPrev,
    Wire,
    Silhouette,
    Frame,
    Stats,
    SizeDown,
    SizeUp,
    Adjust,
    /// The ring of twelve places opened at the pen (`radial.rs`).
    QuickMenu,
    Keys,
    LevelUp,
    LevelDown,
    Subdivide,
    SubdivideSimple,
    Remesh,
    RemeshSize,
    NewShape,
    Merge,
    /// Mirror the object in hand across the scene's X, Y or Z plane, or (the `Own` ones) its own.
    SceneMirror(u8),
    OwnMirror(u8),
    SnapOrbit,
    ViewFront,
    ViewBack,
    ViewRight,
    ViewLeft,
    ViewTop,
    ViewBottom,
    ViewOrtho,
    TurnLeft,
    TurnRight,
    TurnUp,
    TurnDown,
    CurveDelete,
    CurveMake,
    /// The Tips and stamps panel, open or folded away.
    TipsLibrary,
    /// Pick a square of the model to keep as a stamp.
    StampCut,
    /// Star the stamp or tip in hand (or take its star off).
    StampFavourite,
    NavOrbit,
    NavPan,
    NavZoom,
}

/// One action's record.
pub struct Def {
    pub action: Action,
    /// What is saved under. Never changes once shipped.
    pub id: String,
    pub name: String,
    pub group: &'static str,
    pub keys: Vec<Chord>,
    pub kind: Kind,
    /// One line on what it does, shown in the editor.
    pub about: &'static str,
    /// Other names to find it by.
    pub words: &'static str,
}

/// The groups, in the order the editor and the README list them.
pub const GROUPS: [&str; 10] = ["Brushes", "Sculpt", "Edit", "File", "Mask and hide", "Levels and remesh", "Objects", "View", "Camera", "Curves"];

/// The record of every action, in the order the editor lists them.
pub fn defs() -> &'static [Def] {
    static DEFS: OnceLock<Vec<Def>> = OnceLock::new();
    DEFS.get_or_init(build)
}

pub fn def(action: Action) -> &'static Def {
    defs().iter().find(|d| d.action == action).expect("every action has a record")
}

fn build() -> Vec<Def> {
    use Action::*;
    use Kind::*;
    let k = Chord::key;
    let w = Chord::with;
    let p = Chord::pad;
    let mut out = Vec::new();
    for t in crate::brush::Tool::ALL {
        let squash: String = t.name().chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
        out.push(Def { action: Tool(t), id: format!("tool.{squash}"), name: t.name().to_string(), group: "Brushes", keys: t.key().map(Chord::key).into_iter().collect(), kind: Press, about: "Picks the brush", words: if t == crate::brush::Tool::Stamp { "brush tool pick choose stamp stamps vdm vector displacement dragrect horn ear scales rivets library impression" } else if t == crate::brush::Tool::Rig { "rig it rigging skeleton bones armature puppet skin joints pose posing ik grab arm leg hand foot mirror" } else { "brush tool pick choose" } });
    }
    let mut add = |action: Action, id: &str, name: &str, group: &'static str, keys: Vec<Chord>, kind: Kind, about: &'static str, words: &'static str| {
        out.push(Def { action, id: id.to_string(), name: name.to_string(), group, keys, kind, about, words });
    };
    add(TipsLibrary, "tips.library", "Tips and stamps panel", "Brushes", vec![k(Key::Y)], Press, "Opens the library of tips and stamps, or folds it away", "tips stamps library vdm textures pores scales rivets browse");
    add(StampCut, "stamp.cut", "Cut a stamp from the model", "Brushes", vec![w(Key::Y, Mods::SHIFT)], Press, "Click the model where a horn, ear or boss is and it keeps what stands out of the surface there as a stamp", "keep copy take vdm");
    add(StampFavourite, "stamp.favourite", "Star the stamp or tip in hand", "Brushes", vec![w(Key::Y, Mods::ALT)], Press, "Puts the stamp (or the tip) you are using among your favourites, or takes it out", "favourite star pin heart");
    add(Adjust, "adjust", "Size and strength", "Sculpt", vec![k(Key::Q)], Hold, "Hold it and drag on the model: across for the brush size, up and down for its strength", "resize radius pressure opacity flow brush");
    add(QuickMenu, "quick", "Quick menu (hold, then flick)", "Sculpt", vec![k(Key::Backtick)], Hold, "Hold it and a ring of twelve places opens round the pen: flick the way of one and let go. A pen button opens it too", "radial ring pie menu wheel brushes pen button");
    add(SizeDown, "size.down", "Smaller brush", "Sculpt", vec![k(Key::OpenBracket)], Repeat, "Makes the brush a little smaller", "radius shrink");
    add(SizeUp, "size.up", "Bigger brush", "Sculpt", vec![k(Key::CloseBracket)], Repeat, "Makes the brush a little bigger", "radius grow");
    add(Gizmo, "gizmo", "Gizmo on or away", "Sculpt", vec![k(Key::B)], Press, "Move, turn and scale the object, or pose the clay the mask leaves free", "transform move rotate scale handles");
    add(GizmoPose, "gizmo.pose", "Gizmo: move the object or pose the clay", "Sculpt", vec![w(Key::B, Mods::SHIFT)], Press, "With the gizmo on, swaps between moving the object and posing the clay", "pose transform");
    add(MirrorX, "mirror.x", "Mirror across X on or off", "Sculpt", vec![k(Key::X)], Press, "Everything you do on one side is done on the other", "symmetry");
    add(Undo, "undo", "Undo", "Edit", vec![w(Key::Z, Mods::CTRL)], Press, "Takes back the last thing, on the object in hand", "back revert");
    add(Redo, "redo", "Redo", "Edit", vec![w(Key::Z, Mods::CTRL_SHIFT), w(Key::Y, Mods::CTRL)], Press, "Puts back what undo took", "forward again");
    add(Open, "file.open", "Open", "File", vec![w(Key::O, Mods::CTRL)], Press, "Opens a model", "load import");
    add(Save, "file.save", "Save", "File", vec![w(Key::S, Mods::CTRL)], Press, "Saves the model", "write keep");
    add(SaveAs, "file.saveas", "Save as", "File", vec![w(Key::S, Mods::CTRL_SHIFT)], Press, "Saves under a new name", "write copy rename");
    add(MaskInvert, "mask.invert", "Invert the mask", "Mask and hide", vec![w(Key::I, Mods::CTRL)], Press, "Protects what was free and frees what was protected", "swap flip");
    add(MaskClear, "mask.clear", "Clear the mask", "Mask and hide", vec![w(Key::I, Mods::CTRL_SHIFT)], Press, "Takes all the protection off", "remove reset");
    add(HideMasked, "hide.masked", "Hide what is masked", "Mask and hide", vec![w(Key::H, Mods::CTRL)], Press, "Hides the masked part of the model", "conceal isolate");
    add(HideUnmasked, "hide.unmasked", "Hide what isn't masked", "Mask and hide", vec![w(Key::H, Mods::CTRL_SHIFT)], Press, "Hides everything but the masked part", "conceal isolate");
    add(ShowAll, "hide.show", "Show everything", "Mask and hide", vec![w(Key::H, Mods::ALT)], Press, "Brings back everything that was hidden", "unhide reveal");
    add(HideBox, "hide.box", "Hide a box (hold, then drag)", "Mask and hide", vec![k(Key::H)], Hold, "Hold it and drag a box over the part to hide", "conceal rectangle");
    add(HideLasso, "hide.lasso", "Hide a lasso (hold, then drag)", "Mask and hide", vec![w(Key::H, Mods::SHIFT)], Hold, "Hold it and draw round the part to hide", "conceal freehand");
    add(LevelUp, "levels.up", "Up a level", "Levels and remesh", vec![k(Key::D)], Press, "Steps up to the next subdivision level, with the detail you made there", "higher finer");
    add(LevelDown, "levels.down", "Down a level", "Levels and remesh", vec![w(Key::D, Mods::SHIFT)], Press, "Steps down to a lower level to make big changes", "lower coarser");
    add(Subdivide, "levels.subdivide", "Subdivide", "Levels and remesh", vec![w(Key::D, Mods::CTRL)], Press, "Adds a level of detail and smooths it", "divide add level");
    add(SubdivideSimple, "levels.subdivide.simple", "Subdivide the simple way", "Levels and remesh", vec![w(Key::D, Mods::CTRL_SHIFT)], Press, "Adds a level of detail without smoothing", "divide add level");
    add(Remesh, "remesh", "Remesh", "Levels and remesh", vec![w(Key::R, Mods::CTRL)], Press, "Remeshes at the size you chose", "retopo even triangles");
    add(RemeshSize, "remesh.size", "Remesh size (hold, then drag)", "Levels and remesh", vec![k(Key::V)], Hold, "Hold it and drag across the model to set how fine the remesh is", "voxel resolution");
    add(NewShape, "shape.new", "Add a shape", "Objects", vec![w(Key::A, Mods::SHIFT)], Press, "A menu of shapes at the pointer", "primitive sphere cube cylinder create");
    add(Merge, "objects.merge", "Merge the picked objects", "Objects", vec![w(Key::M, Mods::CTRL_SHIFT)], Press, "Joins the picked objects into one", "join combine");
    for (axis, key) in [Key::X, Key::Y, Key::Z].into_iter().enumerate() {
        let name = ["X", "Y", "Z"][axis];
        let (id, id2) = (format!("objects.mirror.scene.{}", name.to_lowercase()), format!("objects.mirror.own.{}", name.to_lowercase()));
        // Ctrl+Shift+Z is Redo's, so the scene's Z mirror comes with no key (the Objects panel's Mirror menu does it, and you can give it one).
        let scene_keys = if axis == 2 { vec![] } else { vec![w(key, Mods::CTRL_SHIFT)] };
        out.push(Def { action: SceneMirror(axis as u8), id, name: format!("Mirror the object across {name}, in the scene"), group: "Objects", keys: scene_keys, kind: Press, about: "Makes a mirrored copy across the plane of the scene", words: "flip reflect symmetry" });
        out.push(Def { action: OwnMirror(axis as u8), id: id2, name: format!("Mirror the object across {name}, on its own plane"), group: "Objects", keys: vec![w(key, Mods::CTRL_SHIFT_ALT)], kind: Press, about: "Makes a mirrored copy across the object's own plane", words: "flip reflect symmetry" });
    }
    let mut add = |action: Action, id: &str, name: &str, group: &'static str, keys: Vec<Chord>, kind: Kind, about: &'static str, words: &'static str| {
        out.push(Def { action, id: id.to_string(), name: name.to_string(), group, keys, kind, about, words });
    };
    add(LookNext, "view.look", "Next look", "View", vec![k(Key::M)], Press, "Steps through the looks (clay, matcap and so on)", "material shading studio");
    add(LookPrev, "view.look.prev", "Look before", "View", vec![w(Key::M, Mods::SHIFT)], Press, "Steps back through the looks", "material shading studio");
    add(Wire, "view.wire", "Wireframe", "View", vec![k(Key::W)], Press, "Triangle edges over the model", "triangles mesh edges");
    add(Silhouette, "view.silhouette", "Silhouette", "View", vec![k(Key::S)], Press, "The model pure black against a light ground", "outline shadow");
    add(Frame, "view.frame", "Frame the model", "View", vec![k(Key::F), p(10, Mods::NONE)], Press, "Swings the view to take in the whole model", "fit zoom all centre center home");
    add(Stats, "view.stats", "Cost line on or off", "View", vec![k(Key::F3)], Press, "Shows or hides the line of timings at the foot", "fps frame time statistics");
    add(Keys, "keys", "Keys and navigation", "View", vec![k(Key::F1)], Press, "Opens this list, and the navigation presets", "shortcuts help settings rebind preferences controls");
    add(SnapOrbit, "camera.snap", "Snap the turn to a side (hold)", "Camera", vec![k(Key::A)], Hold, "Hold it as you turn the view and it settles square to the nearest side", "align axis ortho");
    add(ViewFront, "camera.front", "Front view", "Camera", vec![p(1, Mods::NONE)], Press, "Looks at the model from the front", "numpad");
    add(ViewBack, "camera.back", "Back view", "Camera", vec![p(1, Mods::CTRL)], Press, "Looks at the model from behind", "numpad");
    add(ViewRight, "camera.right", "Right view", "Camera", vec![p(3, Mods::NONE)], Press, "Looks at the model from its right", "numpad");
    add(ViewLeft, "camera.left", "Left view", "Camera", vec![p(3, Mods::CTRL)], Press, "Looks at the model from its left", "numpad");
    add(ViewTop, "camera.top", "Top view", "Camera", vec![p(7, Mods::NONE)], Press, "Looks down on the model", "numpad");
    add(ViewBottom, "camera.bottom", "Bottom view", "Camera", vec![p(7, Mods::CTRL)], Press, "Looks up at the model from below", "numpad");
    add(ViewOrtho, "camera.ortho", "Perspective or orthographic", "Camera", vec![p(5, Mods::NONE)], Press, "Switches between a lens with perspective and a flat one", "lens parallel");
    add(TurnLeft, "camera.turn.left", "Turn the view left", "Camera", vec![p(4, Mods::NONE)], Press, "Turns the view a step to the left", "orbit rotate");
    add(TurnRight, "camera.turn.right", "Turn the view right", "Camera", vec![p(6, Mods::NONE)], Press, "Turns the view a step to the right", "orbit rotate");
    add(TurnUp, "camera.turn.up", "Turn the view up", "Camera", vec![p(8, Mods::NONE)], Press, "Tips the view a step upwards", "orbit rotate");
    add(TurnDown, "camera.turn.down", "Turn the view down", "Camera", vec![p(2, Mods::NONE)], Press, "Tips the view a step downwards", "orbit rotate");
    add(NavOrbit, "nav.orbit", "Turn the view (hold, then drag)", "Camera", vec![], Hold, "Hold it and drag anywhere to turn the view, even on the model: for a pen button, so a pen alone can move about", "orbit rotate pen button");
    add(NavPan, "nav.pan", "Slide the view (hold, then drag)", "Camera", vec![], Hold, "Hold it and drag anywhere to slide the view", "pan move pen button");
    add(NavZoom, "nav.zoom", "Zoom (hold, then drag)", "Camera", vec![], Hold, "Hold it and drag up or down anywhere to come closer or go back", "dolly pen button");
    add(CurveDelete, "curve.delete", "Take the picked curve point away", "Curves", vec![k(Key::Delete), k(Key::Backspace)], Press, "With the Tube, the Lathe or Trace, removes the point you picked", "remove");
    add(CurveMake, "curve.make", "Make the curve into clay", "Curves", vec![k(Key::Enter)], Press, "With the Tube, the Lathe or Trace, builds the object from the curve", "finish build confirm");
    out
}

/// Keys that always do what they say, listed in the editor so you know they're taken.
pub const FIXED: [(&str, &str); 4] = [
    ("Escape", "Cancels what you're doing: a stroke, a size drag, a hide box, a dialog"),
    ("Shift, Ctrl, Alt", "Held as you sculpt: Shift smooths, Ctrl paints the mask, Alt digs instead of builds"),
    ("Space", "Held, moves a reference picture instead of sculpting"),
    ("Tab, Enter", "Move between boxes and buttons, and press the one in hand"),
];

impl Action {
    pub fn all() -> impl Iterator<Item = Action> {
        defs().iter().map(|d| d.action)
    }

    pub fn def(self) -> &'static Def {
        def(self)
    }

    pub fn name(self) -> &'static str {
        &self.def().name
    }

    pub fn kind(self) -> Kind {
        self.def().kind
    }
}

/// What one action is bound to: keys (any one does it) and pen buttons.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Bind {
    pub keys: Vec<Chord>,
    pub pen: Vec<PenButton>,
}

/// Why a key can't be given to an action.
#[derive(Clone, PartialEq, Debug)]
pub enum Refusal {
    /// Another action has it.
    Taken(Action),
    /// A key that is not for sale, and why.
    Reserved(&'static str),
    /// A key that can't be held down as a pad key can't (a held action reads the key itself).
    NotHeldable,
}

/// The two kinds of thing a row can take.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Input {
    Key(Chord),
    Pen(PenButton),
}

/// The bindings, the navigation preset, and what the keys did this frame.
#[derive(Default)]
pub struct KeyMap {
    /// The navigation preset, or `None` before one was chosen (the first-run chooser asks).
    pub preset: Option<Preset>,
    /// Only what differs from the table.
    changed: HashMap<Action, Bind>,
    /// Number pad presses this frame (key, modifiers), taken as they are asked for.
    pad: RefCell<Vec<(u8, Mods)>>,
    /// Pen and tablet buttons that went down this frame.
    pen_pressed: RefCell<Vec<PenButton>>,
    /// Pen and tablet buttons that are down now.
    pen_down: Vec<PenButton>,
}

/// The pen buttons each navigation preset comes with. A pen has no middle button of its own to turn the view with, and the quick menu wants one, so: Barro gives both barrel buttons to the quick menu; Blender and ZBrush, whose people expect the pen to turn the view, give the first to the turn and the second to the quick menu; Nomad opens the quick menu with either.
pub fn preset_pen(preset: Preset) -> Vec<(Action, PenButton)> {
    match preset {
        Preset::Barro | Preset::Nomad => vec![(Action::QuickMenu, PenButton::Barrel(1)), (Action::QuickMenu, PenButton::Barrel(2))],
        Preset::Blender | Preset::ZBrush => vec![(Action::NavOrbit, PenButton::Barrel(1)), (Action::QuickMenu, PenButton::Barrel(2))],
    }
}

/// What the tips read (the table with this person's changes), so a tooltip anywhere names the key that works. Set by [`KeyMap::publish`].
static LIVE: RwLock<Option<HashMap<Action, Vec<Chord>>>> = RwLock::new(None);

/// The keys an action has now, for words that name them.
pub fn keys_now(action: Action) -> Vec<Chord> {
    if let Some(map) = LIVE.read().ok().and_then(|g| g.as_ref().map(|m| m.get(&action).cloned())) {
        return map.unwrap_or_default();
    }
    action.def().keys.clone()
}

/// The first key of an action as it reads on a button, or none.
pub fn hint(action: Action) -> Option<String> {
    keys_now(action).first().map(Chord::label)
}

/// ` (Ctrl+Z)` for a tip, or nothing when the action has no key.
pub fn paren(action: Action) -> String {
    hint(action).map(|h| format!(" ({h})")).unwrap_or_default()
}

/// Words with the action's key after them: `Swap masked and free (Ctrl+I)`, or just the words when it has none.
pub fn with_key(text: &str, action: Action) -> String {
    format!("{text}{}", paren(action))
}

/// ` (Shift+B switches)` for a tip about two things one key swaps between, or nothing when it has no key.
pub fn switches(action: Action) -> String {
    hint(action).map(|h| format!(" ({h} switches)")).unwrap_or_default()
}

/// All of an action's keys, joined: `Ctrl+Shift+Z or Ctrl+Y`.
pub fn hints(action: Action) -> String {
    keys_now(action).iter().map(Chord::label).collect::<Vec<_>>().join(" or ")
}

/// The pen button an action has now, if any, for words that name it.
pub fn pen_hint(action: Action) -> Option<String> {
    PEN_LIVE.read().ok().and_then(|g| g.as_ref().and_then(|m| m.get(&action).and_then(|b| b.first().map(PenButton::label))))
}

static PEN_LIVE: RwLock<Option<HashMap<Action, Vec<PenButton>>>> = RwLock::new(None);

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct BindFile {
    #[serde(default)]
    keys: Vec<String>,
    #[serde(default)]
    pen: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct File {
    preset: Option<String>,
    binds: BTreeMap<String, BindFile>,
}

impl KeyMap {
    fn file() -> Option<std::path::PathBuf> {
        Some(crate::update::config_dir()?.join("keys.json"))
    }

    /// Yours from the config folder, or the table as it comes (when benching, so a bench is the same on any machine; `BARRO_NAV` picks the preset for a bench or a capture, and isn't saved).
    pub fn load(bench: bool) -> KeyMap {
        let mut map = if bench { KeyMap::default() } else { Self::file().and_then(|p| std::fs::read(p).ok()).map(|b| Self::from_json(&b)).unwrap_or_default() };
        if let Some(p) = std::env::var("BARRO_NAV").ok().and_then(|n| Preset::parse(&n)) {
            map.preset = Some(p);
        } else if bench {
            map.preset = Some(Preset::Barro);
        }
        map.repair();
        map.publish();
        map
    }

    pub fn from_json(bytes: &[u8]) -> KeyMap {
        let file: File = serde_json::from_slice(bytes).unwrap_or_default();
        let mut map = KeyMap { preset: file.preset.as_deref().and_then(Preset::parse), ..KeyMap::default() };
        for (id, b) in file.binds {
            let Some(d) = defs().iter().find(|d| d.id == id) else { continue };
            let bind = Bind { keys: b.keys.iter().filter_map(|t| Chord::parse(t)).collect(), pen: b.pen.iter().filter_map(|t| PenButton::parse(t)).collect() };
            map.changed.insert(d.action, bind);
        }
        let kept: Vec<Action> = map.changed.keys().copied().collect();
        for a in kept {
            if map.changed[&a] == map.default_of(a) {
                map.changed.remove(&a);
            }
        }
        map
    }

    pub fn to_json(&self) -> Vec<u8> {
        let mut file = File { preset: self.preset.map(|p| p.id().to_string()), ..File::default() };
        for (a, b) in &self.changed {
            file.binds.insert(a.def().id.clone(), BindFile { keys: b.keys.iter().map(Chord::text).collect(), pen: b.pen.iter().map(PenButton::text).collect() });
        }
        serde_json::to_vec_pretty(&file).unwrap_or_default()
    }

    /// Saved at once whenever it changes. A failure is only logged.
    pub fn save(&self) {
        self.publish();
        let Some(path) = Self::file() else { return };
        if let Err(e) = crate::io::atomic::write(&path, false, |w| w.write_all(&self.to_json()).map_err(Into::into)) {
            log::warn!("couldn't save the keys: {e:#}");
        }
    }

    /// Lets the tips read what is bound now.
    pub fn publish(&self) {
        let keys: HashMap<Action, Vec<Chord>> = Action::all().map(|a| (a, self.bind(a).keys)).collect();
        let pen: HashMap<Action, Vec<PenButton>> = Action::all().map(|a| (a, self.bind(a).pen)).filter(|(_, p)| !p.is_empty()).collect();
        if let Ok(mut g) = LIVE.write() {
            *g = Some(keys);
        }
        if let Ok(mut g) = PEN_LIVE.write() {
            *g = Some(pen);
        }
    }

    /// A key two actions both claim (a newer version gave an action a key you had already given another) stays with the one you chose.
    fn repair(&mut self) {
        let mut seen: HashMap<Chord, Action> = HashMap::new();
        for d in defs() {
            let mine = self.changed.contains_key(&d.action);
            for c in self.bind(d.action).keys {
                match seen.get(&c).copied() {
                    Some(other) if self.changed.contains_key(&other) && !mine => self.take_key_off(d.action, c),
                    Some(other) => self.take_key_off(other, c),
                    None => {}
                }
                seen.insert(c, d.action);
            }
        }
    }

    fn take_key_off(&mut self, action: Action, chord: Chord) {
        let mut b = self.bind(action);
        b.keys.retain(|c| *c != chord);
        self.changed.insert(action, b);
    }

    /// What the action comes with: its keys, and the pen buttons the navigation preset gives it.
    pub fn default_of(&self, action: Action) -> Bind {
        let preset = self.preset.unwrap_or(Preset::Barro);
        Bind { keys: action.def().keys.clone(), pen: preset_pen(preset).into_iter().filter(|(a, _)| *a == action).map(|(_, b)| b).collect() }
    }

    /// What the action is bound to now.
    pub fn bind(&self, action: Action) -> Bind {
        self.changed.get(&action).cloned().unwrap_or_else(|| self.default_of(action))
    }

    /// Picks the navigation preset, and with it the pen buttons it comes with (a pen button you had given an action goes back to the preset's, so what you pick is what you get; keys are untouched).
    pub fn set_preset(&mut self, preset: Preset) {
        self.preset = Some(preset);
        let touched: Vec<Action> = self.changed.keys().copied().collect();
        for a in touched {
            let mut b = self.bind(a);
            b.pen = self.default_of(a).pen;
            self.keep(a, b);
        }
    }

    pub fn is_changed(&self, action: Action) -> bool {
        self.changed.contains_key(&action)
    }

    /// Whether a key of the action is held (not its pen button).
    pub fn held_key(&self, ctx: &egui::Context, action: Action) -> bool {
        let bind = self.bind(action);
        ctx.input(|i| bind.keys.iter().any(|c| matches!(c.code, Code::Key(k) if i.key_down(k) && Mods::of(&i.modifiers) == c.mods)))
    }

    /// Whether a pen button of the action is held.
    pub fn held_pen(&self, action: Action) -> bool {
        self.bind(action).pen.iter().any(|p| self.pen_down.contains(p))
    }

    pub fn any_changed(&self) -> bool {
        !self.changed.is_empty()
    }

    pub fn reset(&mut self, action: Action) {
        self.changed.remove(&action);
    }

    pub fn reset_all(&mut self) {
        self.changed.clear();
    }

    /// The action that has this input, other than `except`.
    pub fn owner(&self, input: Input, except: Action) -> Option<Action> {
        Action::all().filter(|a| *a != except).find(|a| {
            let b = self.bind(*a);
            match input {
                Input::Key(c) => b.keys.contains(&c),
                Input::Pen(p) => b.pen.contains(&p),
            }
        })
    }

    /// Whether `input` can be given to `action`, and if not why.
    pub fn check(&self, action: Action, input: Input) -> Result<(), Refusal> {
        if let Input::Key(c) = input {
            if let Some(why) = c.reserved() {
                return Err(Refusal::Reserved(why));
            }
            if matches!(c.code, Code::Pad(_)) && action.kind() == Kind::Hold {
                return Err(Refusal::NotHeldable);
            }
        }
        match self.owner(input, action) {
            Some(other) => Err(Refusal::Taken(other)),
            None => Ok(()),
        }
    }

    /// Gives `action` the key alone (what it had goes), or the pen button alone. Refused when another action has it; see [`KeyMap::swap`].
    pub fn assign(&mut self, action: Action, input: Input) -> Result<(), Refusal> {
        self.check(action, input)?;
        self.put(action, input);
        Ok(())
    }

    fn put(&mut self, action: Action, input: Input) {
        let mut b = self.bind(action);
        match input {
            Input::Key(c) => b.keys = vec![c],
            Input::Pen(p) => b.pen = vec![p],
        }
        self.keep(action, b);
    }

    fn keep(&mut self, action: Action, b: Bind) {
        if b == self.default_of(action) {
            self.changed.remove(&action);
        } else {
            self.changed.insert(action, b);
        }
    }

    /// Gives `action` the input and gives the one that had it what `action` had (nothing, if it had nothing).
    pub fn swap(&mut self, action: Action, input: Input) -> Result<(), Refusal> {
        let Some(other) = self.owner(input, action) else { return self.assign(action, input) };
        if let Input::Key(c) = input {
            if let Some(why) = c.reserved() {
                return Err(Refusal::Reserved(why));
            }
            if matches!(c.code, Code::Pad(_)) && action.kind() == Kind::Hold {
                return Err(Refusal::NotHeldable);
            }
        }
        let (mine, theirs) = (self.bind(action), self.bind(other));
        let (mut mine_after, mut theirs_after) = (mine.clone(), theirs.clone());
        match input {
            Input::Key(c) => {
                mine_after.keys = vec![c];
                theirs_after.keys.retain(|x| *x != c);
                // What I had goes to them, unless that is a key they can't take (a pad key on a held action).
                let heldable = |x: &Chord| other.kind() != Kind::Hold || !matches!(x.code, Code::Pad(_));
                theirs_after.keys.extend(mine.keys.iter().copied().filter(|x| heldable(x) && *x != c));
            }
            Input::Pen(p) => {
                mine_after.pen = vec![p];
                theirs_after.pen.retain(|x| *x != p);
                theirs_after.pen.extend(mine.pen.iter().copied().filter(|x| *x != p));
            }
        }
        self.keep(action, mine_after);
        self.keep(other, theirs_after);
        Ok(())
    }

    /// Takes every key (or the pen button) off an action.
    pub fn clear(&mut self, action: Action, pen: bool) {
        let mut b = self.bind(action);
        if pen {
            b.pen.clear();
        } else {
            b.keys.clear();
        }
        self.keep(action, b);
    }

    // What the keys did this frame.

    /// Takes in this frame's number pad and pen presses, and what the pen holds. Call once a frame, before anything asks.
    pub fn begin_frame(&mut self, pad: Vec<(u8, Mods)>, pen_presses: Vec<PenButton>, pen_down: Vec<PenButton>) {
        *self.pad.borrow_mut() = pad;
        *self.pen_pressed.borrow_mut() = pen_presses;
        self.pen_down = pen_down;
    }

    /// Whether `action` was asked for this frame, by a key or a pen button, taking the press so it's counted once.
    pub fn fired(&self, ctx: &egui::Context, action: Action) -> bool {
        let bind = self.bind(action);
        let repeats = action.kind() == Kind::Repeat;
        let mut hit = false;
        for c in &bind.keys {
            match c.code {
                Code::Key(k) => {
                    hit |= ctx.input_mut(|i| match i.events.iter().position(|e| matches!(e, egui::Event::Key { key, pressed: true, repeat, modifiers, .. } if *key == k && (repeats || !*repeat) && Mods::of(modifiers) == c.mods)) {
                        Some(at) => {
                            i.events.remove(at);
                            true
                        }
                        None => false,
                    });
                }
                Code::Pad(p) => {
                    let mut pad = self.pad.borrow_mut();
                    if let Some(at) = pad.iter().position(|(q, m)| *q == p && *m == c.mods) {
                        pad.remove(at);
                        hit = true;
                    }
                }
            }
        }
        let mut pressed = self.pen_pressed.borrow_mut();
        for p in &bind.pen {
            if let Some(at) = pressed.iter().position(|q| q == p) {
                pressed.remove(at);
                hit = true;
            }
        }
        hit
    }

    /// Whether `action` is held now (a key with exactly its modifiers, or its pen button).
    pub fn held(&self, ctx: &egui::Context, action: Action) -> bool {
        self.held_key(ctx, action) || self.held_pen(action)
    }

    /// Whether some action has this number pad key.
    pub fn pad_is_bound(&self, pad: u8) -> bool {
        Action::all().any(|a| self.bind(a).keys.iter().any(|c| c.code == Code::Pad(pad)))
    }

    /// The pen buttons that mean something as they are, so the pointer button a driver sends with them is left out of what egui sees.
    pub fn pen_bound(&self) -> Vec<PenButton> {
        Action::all().flat_map(|a| self.bind(a).pen).collect()
    }
}

/// The key as the README prints it.
fn readme_keys(d: &Def) -> String {
    let keys = d.keys.iter().map(|c| format!("**{}**", c.label())).collect::<Vec<_>>().join(" or ");
    if keys.is_empty() { "no key".to_string() } else { keys }
}

/// The start and end of the part of the README that is written from the table.
pub const README_START: &str = "<!-- keys:start (written from src/keymap.rs: BARRO_WRITE_KEYS=1 cargo test --release readme_keys, then commit) -->";
pub const README_END: &str = "<!-- keys:end -->";

/// The README's table of keys, one line to a group, every action in it with its key as it comes.
pub fn readme_table() -> String {
    let mut out = String::new();
    for g in GROUPS {
        let rows: Vec<String> = defs().iter().filter(|d| d.group == g && !d.keys.is_empty()).map(|d| format!("{} {}", d.name, readme_keys(d))).collect();
        if rows.is_empty() {
            continue;
        }
        out.push_str(&format!("- **{g}:** {}\n", rows.join("; ")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_has_one_record_with_its_own_id() {
        let mut ids: Vec<&str> = defs().iter().map(|d| d.id.as_str()).collect();
        ids.sort();
        let n = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), n, "two actions share an id");
        for d in defs() {
            assert!(GROUPS.contains(&d.group), "{} is in a group the editor doesn't list", d.name);
            assert!(!d.about.is_empty() && !d.name.is_empty());
        }
    }

    #[test]
    fn no_two_actions_come_with_the_same_key() {
        let mut seen: HashMap<Chord, &str> = HashMap::new();
        for d in defs() {
            for c in &d.keys {
                assert!(c.reserved().is_none(), "{} comes with {}, which is reserved", d.name, c.label());
                if let Some(other) = seen.insert(*c, &d.name) {
                    panic!("{} and {other} both come with {}", d.name, c.label());
                }
            }
        }
    }

    #[test]
    fn a_held_action_never_comes_with_a_pad_key() {
        for d in defs().iter().filter(|d| d.kind == Kind::Hold) {
            assert!(d.keys.iter().all(|c| matches!(c.code, Code::Key(_))), "{} is held", d.name);
        }
    }

    #[test]
    fn a_key_reads_back_as_it_was_written() {
        for k in Key::ALL {
            for mods in [Mods::NONE, Mods::CTRL, Mods::CTRL_SHIFT_ALT] {
                let c = Chord::with(*k, mods);
                assert_eq!(Chord::parse(&c.text()), Some(c), "{c:?} as {}", c.text());
            }
        }
        for p in 0..16 {
            let c = Chord::pad(p, Mods::CTRL);
            assert_eq!(Chord::parse(&c.text()), Some(c));
        }
        assert_eq!(Chord::parse("Shift+Z"), Some(Chord::with(Key::Z, Mods::SHIFT)));
        assert_eq!(Chord::parse("Plus"), Some(Chord::key(Key::Plus)));
        assert_eq!(Chord::parse("nonsense"), None);
        for b in [PenButton::Barrel(4), PenButton::Express(7)] {
            assert_eq!(PenButton::parse(&b.text()), Some(b));
        }
        assert_eq!(PenButton::parse("Barrel0"), None);
    }

    #[test]
    fn what_you_change_is_saved_and_read_back_and_what_you_didnt_isnt_saved() {
        let mut m = KeyMap::default();
        assert!(m.to_json().len() < 80);
        m.assign(Action::Wire, Input::Key(Chord::key(Key::Num0))).unwrap_err();
        m.assign(Action::Wire, Input::Key(Chord::with(Key::W, Mods::ALT))).unwrap();
        m.assign(Action::Adjust, Input::Pen(PenButton::Barrel(3))).unwrap();
        m.preset = Some(Preset::Blender);
        let back = KeyMap::from_json(&m.to_json());
        assert_eq!(back.bind(Action::Wire).keys, vec![Chord::with(Key::W, Mods::ALT)]);
        assert_eq!(back.bind(Action::Adjust).pen, vec![PenButton::Barrel(3)]);
        assert_eq!(back.bind(Action::Adjust).keys, vec![Chord::key(Key::Q)]);
        assert_eq!(back.preset, Some(Preset::Blender));
        assert!(!back.is_changed(Action::Undo));
        // Putting it back the way it comes leaves nothing to save.
        let mut m = back;
        m.assign(Action::Wire, Input::Key(Chord::key(Key::W))).unwrap();
        m.clear(Action::Adjust, true);
        assert!(!m.any_changed());
    }

    #[test]
    fn a_key_someone_else_has_is_refused_or_swapped() {
        let mut m = KeyMap::default();
        let b = Input::Key(Chord::key(Key::B));
        assert_eq!(m.assign(Action::Wire, b), Err(Refusal::Taken(Action::Gizmo)));
        assert_eq!(m.bind(Action::Wire).keys, vec![Chord::key(Key::W)]);
        m.swap(Action::Wire, b).unwrap();
        assert_eq!(m.bind(Action::Wire).keys, vec![Chord::key(Key::B)]);
        assert_eq!(m.bind(Action::Gizmo).keys, vec![Chord::key(Key::W)]);
        // Nothing is ever bound twice after a swap.
        let mut seen = HashMap::new();
        for a in Action::all() {
            for c in m.bind(a).keys {
                assert!(seen.insert(c, a).is_none(), "{c:?}");
            }
        }
    }

    #[test]
    fn a_swap_with_an_action_that_had_no_key_leaves_the_other_with_none() {
        let mut m = KeyMap::default();
        m.swap(Action::NavPan, Input::Key(Chord::key(Key::W))).unwrap();
        assert!(m.bind(Action::Wire).keys.is_empty());
        assert_eq!(m.bind(Action::NavPan).keys, vec![Chord::key(Key::W)]);
    }

    #[test]
    fn escape_and_pad_keys_on_a_held_action_are_refused() {
        let m = KeyMap::default();
        assert!(matches!(m.check(Action::Wire, Input::Key(Chord::key(Key::Escape))), Err(Refusal::Reserved(_))));
        assert_eq!(m.check(Action::Adjust, Input::Key(Chord::pad(9, Mods::NONE))), Err(Refusal::NotHeldable));
        assert!(m.check(Action::Wire, Input::Key(Chord::pad(9, Mods::NONE))).is_ok());
    }

    #[test]
    fn a_pen_button_is_given_to_one_action() {
        let mut m = KeyMap::default();
        m.assign(Action::Adjust, Input::Pen(PenButton::Barrel(4))).unwrap();
        assert_eq!(m.assign(Action::NavOrbit, Input::Pen(PenButton::Barrel(4))), Err(Refusal::Taken(Action::Adjust)));
        m.swap(Action::NavOrbit, Input::Pen(PenButton::Barrel(4))).unwrap();
        assert_eq!(m.bind(Action::NavOrbit).pen, vec![PenButton::Barrel(4)]);
        assert!(m.bind(Action::Adjust).pen.is_empty());
        assert!(m.pen_bound().contains(&PenButton::Barrel(4)));
    }

    #[test]
    fn each_preset_gives_the_barrel_buttons_jobs_and_no_two_the_same() {
        for p in Preset::ALL {
            let mut m = KeyMap::default();
            m.set_preset(p);
            let mut seen = HashMap::new();
            for a in Action::all() {
                for b in m.bind(a).pen {
                    assert!(seen.insert(b, a).is_none(), "{} gives {b:?} to two actions", p.name());
                }
            }
            assert!(m.pen_bound().contains(&PenButton::Barrel(1)) && m.pen_bound().contains(&PenButton::Barrel(2)));
            // The quick menu is always on a pen button, or the ring couldn't be opened with the pen.
            assert!(!m.bind(Action::QuickMenu).pen.is_empty(), "{}", p.name());
        }
        // Blender and ZBrush people expect the pen's button to turn the view.
        for p in [Preset::Blender, Preset::ZBrush] {
            let mut m = KeyMap::default();
            m.set_preset(p);
            assert_eq!(m.bind(Action::NavOrbit).pen, vec![PenButton::Barrel(1)]);
        }
        assert!(KeyMap::default().bind(Action::NavOrbit).pen.is_empty());
    }

    #[test]
    fn choosing_a_preset_sets_the_pen_buttons_and_keeps_your_keys() {
        let mut m = KeyMap::default();
        m.assign(Action::Wire, Input::Key(Chord::with(Key::W, Mods::ALT))).unwrap();
        m.assign(Action::Adjust, Input::Pen(PenButton::Barrel(1))).unwrap_err();
        m.swap(Action::Adjust, Input::Pen(PenButton::Barrel(1))).unwrap();
        m.set_preset(Preset::Blender);
        assert_eq!(m.bind(Action::Wire).keys, vec![Chord::with(Key::W, Mods::ALT)]);
        assert!(m.bind(Action::Adjust).pen.is_empty());
        assert_eq!(m.bind(Action::NavOrbit).pen, vec![PenButton::Barrel(1)]);
        // Saved and read back, the preset's defaults come with it and aren't saved as changes.
        let back = KeyMap::from_json(&m.to_json());
        assert_eq!(back.bind(Action::NavOrbit).pen, vec![PenButton::Barrel(1)]);
        assert!(!back.is_changed(Action::NavOrbit));
    }

    #[test]
    fn a_key_a_later_version_hands_out_stays_with_the_one_you_chose() {
        // Alt+Z was never Undo's; if you gave it to Wire, and a later table gave it to Undo, you keep it.
        let mut m = KeyMap::default();
        m.changed.insert(Action::Wire, Bind { keys: vec![Chord::with(Key::Z, Mods::CTRL)], pen: vec![] });
        m.repair();
        assert_eq!(m.bind(Action::Wire).keys, vec![Chord::with(Key::Z, Mods::CTRL)]);
        assert!(m.bind(Action::Undo).keys.is_empty());
    }

    #[test]
    fn a_brush_has_a_number_or_a_letter_no_other_action_uses() {
        let numbers = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9, Key::Num0];
        // A brush's letter is never another action's on its own or with Shift or Alt (a Ctrl chord may share it: Ctrl+R remeshes and R is Scrape), and N and O are kept back for New and Open.
        let used: Vec<Key> = defs()
            .iter()
            .filter(|d| !matches!(d.action, Action::Tool(_)))
            .flat_map(|d| d.keys.iter())
            .filter(|c| !c.mods.ctrl)
            .filter_map(|c| if let Code::Key(k) = c.code { Some(k) } else { None })
            .chain([Key::N, Key::O])
            .collect();
        for t in Tool::ALL {
            let Some(c) = def(Action::Tool(t)).keys.first().copied() else { continue };
            let Code::Key(k) = c.code else { panic!("{} has a pad key", t.name()) };
            assert!(c.mods == Mods::NONE, "{} has a chord", t.name());
            assert!(numbers.contains(&k) || k.name().len() == 1 && k.name().chars().all(|c| c.is_ascii_uppercase()), "{} has an odd key {k:?}", t.name());
            assert!(!used.contains(&k), "{} takes {k:?}, which another action uses", t.name());
        }
    }

    #[test]
    fn the_stamp_brush_has_a_letter_and_the_library_has_its_keys() {
        assert_eq!(Tool::Stamp.key(), Some(Key::I));
        assert_eq!(def(Action::Tool(Tool::Stamp)).keys, vec![Chord::key(Key::I)]);
        for a in [Action::TipsLibrary, Action::StampCut, Action::StampFavourite] {
            assert!(!def(a).keys.is_empty(), "{} has no key", def(a).name);
        }
        // The editor's search finds them by what a person would ask for.
        for (said, action) in [("stamp", Action::Tool(Tool::Stamp)), ("vdm", Action::Tool(Tool::Stamp)), ("horn", Action::StampCut), ("textures", Action::TipsLibrary), ("star", Action::StampFavourite)] {
            let d = action.def();
            let hay = format!("{} {} {}", d.name, d.about, d.words).to_lowercase();
            assert!(hay.contains(said), "{said} doesn't find {}", d.name);
        }
    }

    #[test]
    fn search_words_name_what_a_person_would_ask_for() {
        // The plain ways of asking, each of which has to land on the action (the editor's search reads these).
        for (said, action) in [("symmetry", Action::MirrorX), ("pressure", Action::Adjust), ("shortcuts", Action::Keys), ("fps", Action::Stats), ("unhide", Action::ShowAll)] {
            let d = action.def();
            let hay = format!("{} {} {}", d.name, d.about, d.words).to_lowercase();
            assert!(hay.contains(said), "{said} doesn't find {}", d.name);
        }
    }

    /// The README's key table is the table above, as it comes. `BARRO_WRITE_KEYS=1` rewrites it.
    #[test]
    fn readme_keys_are_written_from_the_table() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/README.md");
        let text = std::fs::read_to_string(path).unwrap();
        let (a, b) = (text.find(README_START).expect("the README has its key table"), text.find(README_END).expect("and its end"));
        let want = format!("{README_START}\n{}{README_END}", readme_table());
        if std::env::var_os("BARRO_WRITE_KEYS").is_some() {
            let mut out = text.clone();
            out.replace_range(a..b + README_END.len(), &want);
            std::fs::write(path, out).unwrap();
            return;
        }
        assert_eq!(&text[a..b + README_END.len()], want, "the README's key table is out of date: BARRO_WRITE_KEYS=1 cargo test --release readme_keys");
    }

    /// Every key the README's prose names in bold is a key some action has, so a key can't be left in the words after it moves.
    #[test]
    fn the_readme_names_only_keys_that_do_something() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")).unwrap();
        let prose = &text[..text.find(README_START).unwrap()];
        let known: Vec<String> = defs().iter().flat_map(|d| d.keys.iter().map(Chord::label)).chain(["Shift", "Ctrl", "Alt", "Escape", "Space", "Tab", "Enter", "Delete"].map(String::from)).collect();
        let mut bad = Vec::new();
        for (n, part) in prose.split("**").enumerate() {
            // Odd parts are the bold ones.
            if n % 2 == 0 {
                continue;
            }
            let looks_like_a_key = part.len() <= 18 && (part.starts_with("Ctrl+") || part.starts_with("Shift+") || part.starts_with("Alt+") || part.len() == 1 || part.starts_with('F') && part[1..].chars().all(|c| c.is_ascii_digit()) && part.len() > 1);
            if looks_like_a_key && !known.iter().any(|k| k == part) {
                bad.push(part.to_string());
            }
        }
        assert!(bad.is_empty(), "the README names keys no action has: {bad:?}");
    }

    /// What asking about every action costs a frame, `cargo test --release keys_frame_timing -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn keys_frame_timing() {
        let ctx = egui::Context::default();
        let m = KeyMap::default();
        let t = std::time::Instant::now();
        let n = 2000;
        let mut hits = 0;
        for _ in 0..n {
            for a in Action::all() {
                hits += m.fired(&ctx, a) as usize + m.held(&ctx, a) as usize;
            }
            hits += m.pen_bound().len();
        }
        let per = t.elapsed().as_secs_f64() * 1e6 / n as f64;
        println!("every action asked once a frame: {per:.1} us ({hits})");
    }
}
