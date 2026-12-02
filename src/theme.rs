//! Direction A layout (dark ground, full-bleed viewport, floating rounded panels) in the
//! "Umber and brass" palette (shared with Umber, the sister app): warm charcoal, ivory text, one burnished brass accent. The
//! viewport itself stays neutral grey so it never skews colour judgement.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle};

/// Every colour the interface is drawn in. Two sets: **Umber and brass** (dark, the default,
/// for long painting sessions) and **Parchment** (light, for bright rooms).
pub struct Palette {
    pub ground: Color32,
    pub topbar: Color32,
    pub topbar_line: Color32,
    pub viewport: Color32,
    pub panel: Color32,
    pub panel_line: Color32,
    pub raised: Color32,
    pub seg_bg: Color32,
    pub seg_on: Color32,
    pub track: Color32,
    pub well: Color32,
    pub text: Color32,
    pub text_2: Color32,
    pub text_3: Color32,
    pub icon: Color32,
    pub icon_off: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub accent_soft_bg: Color32,
    pub accent_soft_line: Color32,
    pub accent_soft_text: Color32,
    /// Behind a row or button the pointer is over.
    pub hover: Color32,
    /// The accent under the pointer.
    pub accent_hover: Color32,
    /// Round a picked row.
    pub selected_line: Color32,
    /// A segmented control's picked label.
    pub seg_text_on: Color32,
    /// Its other labels.
    pub seg_text: Color32,
    /// Round the colour swatches.
    pub swatch_ring: Color32,
    /// An empty thumbnail's checkerboard.
    pub checker_a: Color32,
    pub checker_b: Color32,
    /// Warnings and things that went wrong.
    pub warn: Color32,
    /// Grid lines over a map.
    pub grid: Color32,
    /// Behind picked list items, selected text and the filled part of a slider; read with the
    /// ordinary text colour on top.
    pub selection: Color32,
    /// How dark the shadow under a floating panel is.
    pub shadow_alpha: u8,
    pub light: bool,
}

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub static DARK: Palette = Palette {
    ground: rgb(0x110f0d),
    topbar: rgb(0x15120f),
    topbar_line: rgb(0x2a251f),
    viewport: rgb(0x1b1b1c),
    panel: rgb(0x1d1915),
    panel_line: rgb(0x332c25),
    raised: rgb(0x2a241e),
    seg_bg: rgb(0x17140f),
    seg_on: rgb(0x352d25),
    track: rgb(0x3a332b),
    well: rgb(0x14110e),
    text: rgb(0xf1e9dc),
    text_2: rgb(0xcdbfac),
    text_3: rgb(0xa39582),
    icon: rgb(0xbcae9a),
    icon_off: rgb(0x5a5249),
    accent: rgb(0xc9a063),
    on_accent: rgb(0x1b1309),
    accent_soft_bg: rgb(0x2e261b),
    accent_soft_line: rgb(0x7d6440),
    accent_soft_text: rgb(0xe6c896),
    hover: rgb(0x221e19),
    accent_hover: rgb(0xddb67c),
    selected_line: rgb(0x5a4a33),
    seg_text_on: rgb(0xf6efe3),
    seg_text: rgb(0xa89a87),
    swatch_ring: rgb(0x544a3f),
    checker_a: rgb(0x2a251f),
    checker_b: rgb(0x362f28),
    warn: rgb(0xe07d62),
    grid: rgb(0x332c25),
    selection: rgb(0xc9a063),
    shadow_alpha: 115,
    light: false,
};

/// Parchment: warm paper, umber-brown ink, an umber accent and a neutral mid-grey viewport.
pub static LIGHT: Palette = Palette {
    ground: rgb(0xece6dd),
    topbar: rgb(0xf6f2ec),
    topbar_line: rgb(0xddd5ca),
    viewport: rgb(0x5b5a58),
    panel: rgb(0xfaf7f2),
    panel_line: rgb(0xe0d8cc),
    raised: rgb(0xefe8de),
    seg_bg: rgb(0xebe4d9),
    seg_on: rgb(0xffffff),
    track: rgb(0xddd4c7),
    well: rgb(0xe6ded3),
    text: rgb(0x231c17),
    text_2: rgb(0x4a3f36),
    text_3: rgb(0x6e6155),
    icon: rgb(0x5a4e44),
    icon_off: rgb(0xc9bfb2),
    accent: rgb(0x6b4a33),
    on_accent: rgb(0xfbf6ef),
    accent_soft_bg: rgb(0xefe3d6),
    accent_soft_line: rgb(0xb89878),
    accent_soft_text: rgb(0x5a3c27),
    hover: rgb(0xf1ebe2),
    accent_hover: rgb(0x7f5a40),
    selected_line: rgb(0xc9ab8c),
    seg_text_on: rgb(0x231c17),
    seg_text: rgb(0x6e6155),
    swatch_ring: rgb(0xb5a998),
    checker_a: rgb(0xe6ded3),
    checker_b: rgb(0xd6ccbe),
    warn: rgb(0xb04a2e),
    grid: rgb(0xa89a87),
    selection: rgb(0xd9c1a2),
    shadow_alpha: 40,
    light: true,
};

static IS_LIGHT: AtomicBool = AtomicBool::new(false);

/// The palette in use.
#[inline]
pub fn pal() -> &'static Palette {
    if IS_LIGHT.load(Ordering::Relaxed) { &LIGHT } else { &DARK }
}

pub fn is_light() -> bool {
    IS_LIGHT.load(Ordering::Relaxed)
}

/// Switch between the two palettes; egui's own colours follow on the next frame.
pub fn set_light(ctx: &egui::Context, light: bool) {
    IS_LIGHT.store(light, Ordering::Relaxed);
    apply_visuals(ctx);
}

pub const ICONS: &str = "icons";
pub const MONO: &str = "mono";
pub const MEDIUM: &str = "medium";
pub const SEMIBOLD: &str = "semibold";

pub fn install(ctx: &egui::Context, light: bool) {
    install_fonts(ctx);
    IS_LIGHT.store(light, Ordering::Relaxed);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Body, FontId::proportional(13.0)),
            (TextStyle::Button, FontId::proportional(13.0)),
            (TextStyle::Heading, FontId::new(15.0, FontFamily::Name(SEMIBOLD.into()))),
            (TextStyle::Monospace, FontId::new(12.0, FontFamily::Name(MONO.into()))),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        style.spacing.interact_size.y = 30.0;
    });
    apply_visuals(ctx);
}

fn apply_visuals(ctx: &egui::Context) {
    let p = pal();
    // Both of egui's theme slots get the same look, so the system's light or dark setting
    // never overrides the one picked here.
    ctx.set_theme(if p.light { egui::Theme::Light } else { egui::Theme::Dark });
    ctx.all_styles_mut(|style| {
        let v = &mut style.visuals;
        *v = if p.light { egui::Visuals::light() } else { egui::Visuals::dark() };
        v.panel_fill = pal().panel;
        v.window_fill = pal().panel;
        v.extreme_bg_color = p.well;
        v.faint_bg_color = pal().raised;
        v.override_text_color = Some(pal().text);
        v.window_stroke = Stroke::new(1.0, pal().panel_line);
        v.window_corner_radius = CornerRadius::same(14);
        v.menu_corner_radius = CornerRadius::same(10);
        v.window_shadow = panel_shadow();
        v.popup_shadow = panel_shadow();
        v.selection.bg_fill = pal().selection;
        v.selection.stroke = Stroke::new(1.0, pal().on_accent);
        v.hyperlink_color = pal().accent;
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(8);
        }
        v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        v.widgets.inactive.bg_fill = pal().raised;
        v.widgets.hovered.weak_bg_fill = pal().raised;
        v.widgets.hovered.bg_fill = pal().seg_on;
        v.widgets.active.weak_bg_fill = pal().seg_on;
        if p.light {
            for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive] {
                w.fg_stroke.color = pal().text_2;
            }
            for w in [&mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
                w.fg_stroke.color = pal().text;
            }
            v.widgets.noninteractive.bg_stroke.color = pal().panel_line;
            v.widgets.hovered.bg_stroke.color = pal().accent_soft_line;
            v.widgets.open.weak_bg_fill = pal().seg_on;
        }
    });
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let add = |fonts: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    };
    add(&mut fonts, "inter", include_bytes!("../assets/fonts/Inter-Regular.ttf"));
    add(&mut fonts, "inter-medium", include_bytes!("../assets/fonts/Inter-Medium.ttf"));
    add(&mut fonts, "inter-semibold", include_bytes!("../assets/fonts/Inter-SemiBold.ttf"));
    add(&mut fonts, "jbmono", include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"));
    add(&mut fonts, "lucide", include_bytes!("../assets/fonts/lucide.ttf"));

    // Keep egui's bundled fonts as fallbacks for symbols Inter lacks.
    let fallback_prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let fallback_mono = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();

    let with_fallback = |first: &str, rest: &[String]| {
        let mut v = vec![first.to_owned()];
        v.extend(rest.iter().cloned());
        v
    };
    fonts.families.insert(FontFamily::Proportional, with_fallback("inter", &fallback_prop));
    fonts.families.insert(FontFamily::Monospace, with_fallback("jbmono", &fallback_mono));
    fonts.families.insert(FontFamily::Name(MEDIUM.into()), with_fallback("inter-medium", &fallback_prop));
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), with_fallback("inter-semibold", &fallback_prop));
    fonts.families.insert(FontFamily::Name(MONO.into()), with_fallback("jbmono", &fallback_mono));
    fonts.families.insert(FontFamily::Name(ICONS.into()), vec!["lucide".to_owned()]);
    ctx.set_fonts(fonts);
}

pub fn panel_shadow() -> Shadow {
    Shadow { offset: [0, 12], blur: 32, spread: 0, color: Color32::from_black_alpha(pal().shadow_alpha) }
}

/// The rounded, floating panel used for every tool surface over the viewport.
pub fn panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(pal().panel)
        .stroke(Stroke::new(1.0, pal().panel_line))
        .corner_radius(CornerRadius::same(14))
        .shadow(panel_shadow())
        .inner_margin(Margin::same(8))
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ICONS.into()))
}
pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MEDIUM.into()))
}
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MONO.into()))
}

/// How much room a button has round its words inside a menu. egui's own menus squeeze it to 2 by 0 points, which runs
/// the X, Y and Z of a row of toggles into each other; this is the app's own, a little less than outside a menu.
pub const MENU_BUTTON_PADDING: egui::Vec2 = egui::vec2(8.0, 4.0);

/// egui's menu look (no outlines, no fill until hovered) with the app's room round each button.
pub fn menu_style(style: &mut egui::Style) {
    egui::containers::menu::menu_style(style);
    style.spacing.button_padding = MENU_BUTTON_PADDING;
}

fn menu_config() -> egui::containers::menu::MenuConfig {
    egui::containers::menu::MenuConfig::new().style(menu_style)
}

/// `menu` and `context_menu` with the app's menu style: use these in place of egui's `menu_button` and `context_menu`.
pub trait Menus {
    fn menu<'a, R>(&mut self, atoms: impl egui::IntoAtoms<'a>, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<Option<R>>;
}

impl Menus for egui::Ui {
    fn menu<'a, R>(&mut self, atoms: impl egui::IntoAtoms<'a>, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<Option<R>> {
        use egui::containers::menu::{MenuButton, SubMenuButton, is_in_menu};
        let (response, inner) = if is_in_menu(self) { SubMenuButton::new(atoms).config(menu_config()).ui(self, add_contents) } else { MenuButton::new(atoms).config(menu_config()).ui(self, add_contents) };
        egui::InnerResponse::new(inner.map(|i| i.inner), response)
    }
}

pub trait ContextMenus {
    fn context_menu_padded(&self, add_contents: impl FnOnce(&mut egui::Ui)) -> Option<egui::InnerResponse<()>>;
}

impl ContextMenus for egui::Response {
    fn context_menu_padded(&self, add_contents: impl FnOnce(&mut egui::Ui)) -> Option<egui::InnerResponse<()>> {
        egui::Popup::context_menu(self).style(menu_style).show(add_contents)
    }
}
