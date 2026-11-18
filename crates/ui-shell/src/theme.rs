//! Slint-free theme system: the six variants of `design/tokens.md` (themes
//! A "Obsidyen", B "Grafit + Bronz", C "Kutup", each light and dark) and the
//! custom accent rules ("Özel vurgu rengi"). Values are kept as the CSS-like
//! strings of the token table, so they can be compared with it by eye.
//!
//! The settings behind it are `appearance.theme`, `appearance.mode`,
//! `appearance.accent` and `appearance.band_motion` (validated in app-core); an unusable value
//! here falls back to the default, as the settings registry does.

/// A color with 8-bit channels and alpha 0.0 to 1.0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
}

impl Rgba {
    /// `#rrggbb`, `#rgb`, or `rgba(r,g,b,a)` as written in `tokens.md`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(hex) = text.strip_prefix('#') {
            if !hex.is_ascii() {
                return None;
            }
            return match hex.len() {
                6 => Some(Self {
                    r: u8::from_str_radix(&hex[0..2], 16).ok()?,
                    g: u8::from_str_radix(&hex[2..4], 16).ok()?,
                    b: u8::from_str_radix(&hex[4..6], 16).ok()?,
                    a: 1.0,
                }),
                3 => {
                    let d = |i: usize| u8::from_str_radix(&hex[i..=i], 16).ok().map(|v| v * 17);
                    Some(Self {
                        r: d(0)?,
                        g: d(1)?,
                        b: d(2)?,
                        a: 1.0,
                    })
                }
                _ => None,
            };
        }
        let inner = text.strip_prefix("rgba(")?.strip_suffix(')')?;
        let mut parts = inner.split(',').map(str::trim);
        let r = parts.next()?.parse().ok()?;
        let g = parts.next()?.parse().ok()?;
        let b = parts.next()?.parse().ok()?;
        let a: f32 = parts.next()?.parse().ok()?;
        if parts.next().is_some() || !(0.0..=1.0).contains(&a) {
            return None;
        }
        Some(Self { r, g, b, a })
    }

    /// The same color with another alpha.
    #[must_use]
    pub fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    /// Alpha as 0..=255.
    #[must_use]
    pub fn alpha_u8(self) -> u8 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            (self.a.clamp(0.0, 1.0) * 255.0).round() as u8
        }
    }

    /// Brightness 0.0 to 1.0: `0.299 R + 0.587 G + 0.114 B` (tokens.md).
    #[must_use]
    pub fn luminance(self) -> f32 {
        (0.299 * f32::from(self.r) + 0.587 * f32::from(self.g) + 0.114 * f32::from(self.b)) / 255.0
    }
}

/// The three themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeId {
    /// A "Obsidyen": black and white, accent white/black.
    #[default]
    Obsidian,
    /// B "Grafit + Bronz": one bronze accent.
    Graphite,
    /// C "Kutup": frosted white, steel blue.
    Polar,
}

impl ThemeId {
    /// From the `appearance.theme` value.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "obsidian" => Some(Self::Obsidian),
            "graphite" => Some(Self::Graphite),
            "polar" => Some(Self::Polar),
            _ => None,
        }
    }
}

/// The `appearance.mode` choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModeChoice {
    /// Follows the macOS light/dark setting.
    #[default]
    Auto,
    Light,
    Dark,
}

impl ModeChoice {
    /// From the `appearance.mode` value.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    /// Dark or light now, given what the system currently shows.
    #[must_use]
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::Auto => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

/// What the `appearance.*` settings say.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Appearance {
    pub theme: ThemeId,
    pub mode: ModeChoice,
    /// `None`: the theme's own accent.
    pub accent: Option<Rgba>,
    /// `appearance.band_motion`: the band background may drift (default on). Whether it does
    /// also depends on the system, see `band_motion_on` in `chrome_native`.
    pub band_motion: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: ThemeId::default(),
            mode: ModeChoice::default(),
            accent: None,
            band_motion: true,
        }
    }
}

impl Appearance {
    /// From the stored values; each unusable or empty one means its default.
    #[must_use]
    pub fn from_values(theme: &str, mode: &str, accent: &str) -> Self {
        Self {
            theme: ThemeId::parse(theme).unwrap_or_default(),
            mode: ModeChoice::parse(mode).unwrap_or_default(),
            accent: parse_accent(accent),
            band_motion: true,
        }
    }

    /// The same appearance with the `appearance.band_motion` value (`off` turns the drift off;
    /// anything else, an unusable value included, is the default `on`).
    #[must_use]
    pub fn with_band_motion(mut self, value: &str) -> Self {
        self.band_motion = !value.trim().eq_ignore_ascii_case("off");
        self
    }
}

/// Whether the band background drifts now (`tokens.md` section 6): only when the user keeps
/// `appearance.band_motion` on AND macOS Reduce Motion is off AND Low Power Mode is off AND the
/// window is visible (not minimized, fully covered, on another Space or hidden). Any one of them
/// freezes it on its still frame; it resumes when all are clear.
#[must_use]
pub fn band_motion_on(setting: bool, reduce_motion: bool, low_power: bool, visible: bool) -> bool {
    setting && !reduce_motion && !low_power && visible
}

/// `#rrggbb` only (what `appearance.accent` stores); anything else is no accent.
#[must_use]
pub fn parse_accent(value: &str) -> Option<Rgba> {
    let v = value.trim();
    if v.len() == 7 && v.starts_with('#') {
        Rgba::parse(v)
    } else {
        None
    }
}

/// The colors the top bar uses (names as in `tokens.md` section 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub band: Rgba,
    pub band_blob_1: Rgba,
    pub band_blob_2: Rgba,
    pub glass: Rgba,
    pub glass_border: Rgba,
    /// Opaque fill used instead of glass when "Reduce Transparency" is on.
    pub glass_solid: Rgba,
    pub text: Rgba,
    pub text_secondary: Rgba,
    pub accent: Rgba,
    pub accent_on: Rgba,
    pub accent_text: Rgba,
    pub accent_soft: Rgba,
    pub accent_ring: Rgba,
    pub divider: Rgba,
    pub page_bg: Rgba,
    pub dim: Rgba,
    pub pop: Rgba,
    pub pop_border: Rgba,
}

/// One column of the token table.
struct Raw {
    band: &'static str,
    blob1: &'static str,
    blob2: &'static str,
    glass: &'static str,
    glass_border: &'static str,
    glass_solid: &'static str,
    text: &'static str,
    text_secondary: &'static str,
    accent: &'static str,
    accent_on: &'static str,
    accent_text: &'static str,
    accent_soft: &'static str,
    accent_ring: &'static str,
    divider: &'static str,
    page_bg: &'static str,
    dim: &'static str,
    pop: &'static str,
    pop_border: &'static str,
}

const A_DARK: Raw = Raw {
    band: "#0b0b0e",
    blob1: "#3a3a44",
    blob2: "#22222a",
    glass: "rgba(255,255,255,.08)",
    glass_border: "rgba(255,255,255,.14)",
    glass_solid: "#25252b",
    text: "#f5f5f7",
    text_secondary: "rgba(245,245,247,.6)",
    accent: "#ffffff",
    accent_on: "#000000",
    accent_text: "#ffffff",
    accent_soft: "rgba(255,255,255,.16)",
    accent_ring: "rgba(255,255,255,.5)",
    divider: "rgba(255,255,255,.18)",
    page_bg: "#141417",
    dim: "rgba(0,0,0,.35)",
    pop: "rgba(28,28,32,.72)",
    pop_border: "rgba(255,255,255,.16)",
};

const A_LIGHT: Raw = Raw {
    band: "#ececf0",
    blob1: "#ffffff",
    blob2: "#c9c9d2",
    glass: "rgba(255,255,255,.55)",
    glass_border: "rgba(255,255,255,.8)",
    glass_solid: "#f6f6f8",
    text: "#1d1d1f",
    text_secondary: "rgba(29,29,31,.6)",
    accent: "#000000",
    accent_on: "#ffffff",
    accent_text: "#000000",
    accent_soft: "rgba(0,0,0,.08)",
    accent_ring: "rgba(0,0,0,.45)",
    divider: "rgba(0,0,0,.12)",
    page_bg: "#ffffff",
    dim: "rgba(0,0,0,.25)",
    pop: "rgba(255,255,255,.78)",
    pop_border: "rgba(255,255,255,.9)",
};

const B_DARK: Raw = Raw {
    band: "#101013",
    blob1: "#4a3420",
    blob2: "#2a2a30",
    glass: "rgba(255,255,255,.08)",
    glass_border: "rgba(255,255,255,.14)",
    glass_solid: "#26262b",
    text: "#f5f5f7",
    text_secondary: "rgba(245,245,247,.6)",
    accent: "#d9a066",
    accent_on: "#1a1208",
    accent_text: "#d9a066",
    accent_soft: "rgba(217,160,102,.18)",
    accent_ring: "rgba(217,160,102,.55)",
    divider: "rgba(255,255,255,.18)",
    page_bg: "#16161a",
    dim: "rgba(0,0,0,.35)",
    pop: "rgba(28,28,32,.72)",
    pop_border: "rgba(255,255,255,.16)",
};

const B_LIGHT: Raw = Raw {
    band: "#f3eee8",
    blob1: "#ecd6bb",
    blob2: "#e4e4e8",
    glass: "rgba(255,255,255,.55)",
    glass_border: "rgba(255,255,255,.8)",
    glass_solid: "#f9f6f2",
    text: "#1d1d1f",
    text_secondary: "rgba(29,29,31,.6)",
    accent: "#d9a066",
    accent_on: "#1a1208",
    accent_text: "#8f5a1c",
    accent_soft: "rgba(217,160,102,.22)",
    accent_ring: "rgba(176,118,52,.6)",
    divider: "rgba(0,0,0,.12)",
    page_bg: "#ffffff",
    dim: "rgba(0,0,0,.25)",
    pop: "rgba(255,255,255,.78)",
    pop_border: "rgba(255,255,255,.9)",
};

const C_DARK: Raw = Raw {
    band: "#0d1522",
    blob1: "#1f3a5c",
    blob2: "#2a2f45",
    glass: "rgba(200,220,255,.10)",
    glass_border: "rgba(200,220,255,.18)",
    glass_solid: "#1b2535",
    text: "#eef3fa",
    text_secondary: "rgba(238,243,250,.62)",
    accent: "#6fa3dc",
    accent_on: "#07121f",
    accent_text: "#6fa3dc",
    accent_soft: "rgba(111,163,220,.2)",
    accent_ring: "rgba(111,163,220,.6)",
    divider: "rgba(200,220,255,.2)",
    page_bg: "#121a26",
    dim: "rgba(0,0,0,.4)",
    pop: "rgba(24,34,50,.74)",
    pop_border: "rgba(200,220,255,.18)",
};

const C_LIGHT: Raw = Raw {
    band: "#f3f4f7",
    blob1: "#cfe0f5",
    blob2: "#e8dff3",
    glass: "rgba(255,255,255,.55)",
    glass_border: "rgba(255,255,255,.8)",
    glass_solid: "#f7f9fc",
    text: "#1d1d1f",
    text_secondary: "rgba(29,29,31,.6)",
    accent: "#3a6ea5",
    accent_on: "#ffffff",
    accent_text: "#3a6ea5",
    accent_soft: "rgba(58,110,165,.14)",
    accent_ring: "rgba(58,110,165,.55)",
    divider: "rgba(0,0,0,.12)",
    page_bg: "#ffffff",
    dim: "rgba(0,0,0,.25)",
    pop: "rgba(255,255,255,.78)",
    pop_border: "rgba(255,255,255,.9)",
};

fn raw(theme: ThemeId, dark: bool) -> &'static Raw {
    match (theme, dark) {
        (ThemeId::Obsidian, true) => &A_DARK,
        (ThemeId::Obsidian, false) => &A_LIGHT,
        (ThemeId::Graphite, true) => &B_DARK,
        (ThemeId::Graphite, false) => &B_LIGHT,
        (ThemeId::Polar, true) => &C_DARK,
        (ThemeId::Polar, false) => &C_LIGHT,
    }
}

fn c(text: &str) -> Rgba {
    Rgba::parse(text).unwrap_or(Rgba {
        r: 255,
        g: 0,
        b: 255,
        a: 1.0,
    })
}

/// Text color on an accent fill: `#111` when the accent is bright (> 0.6), else `#fff`.
#[must_use]
pub fn accent_on(accent: Rgba) -> Rgba {
    if accent.luminance() > 0.6 {
        c("#111111")
    } else {
        c("#ffffff")
    }
}

/// The palette of a theme variant. A custom `accent` re-derives only the
/// accent tokens (accent, accent-text, accent-on, accent-soft 18 %,
/// accent-ring 55 %); every other token stays from the theme.
#[must_use]
pub fn palette(theme: ThemeId, dark: bool, accent: Option<Rgba>) -> Palette {
    let r = raw(theme, dark);
    let mut p = Palette {
        band: c(r.band),
        band_blob_1: c(r.blob1),
        band_blob_2: c(r.blob2),
        glass: c(r.glass),
        glass_border: c(r.glass_border),
        glass_solid: c(r.glass_solid),
        text: c(r.text),
        text_secondary: c(r.text_secondary),
        accent: c(r.accent),
        accent_on: c(r.accent_on),
        accent_text: c(r.accent_text),
        accent_soft: c(r.accent_soft),
        accent_ring: c(r.accent_ring),
        divider: c(r.divider),
        page_bg: c(r.page_bg),
        dim: c(r.dim),
        pop: c(r.pop),
        pop_border: c(r.pop_border),
    };
    if let Some(a) = accent {
        let a = a.with_alpha(1.0);
        p.accent = a;
        p.accent_text = a;
        p.accent_on = accent_on(a);
        p.accent_soft = a.with_alpha(0.18);
        p.accent_ring = a.with_alpha(0.55);
    }
    p
}

/// The palette of one window: the theme's palette for the chosen look (`system_dark` is the
/// system's current setting, used when the mode is Auto), and for a private window the same
/// palette in violet ([`private_palette`]). Applying a changed appearance to a running window
/// goes through this function, so a private window keeps its private look whatever theme is
/// chosen.
#[must_use]
pub fn window_palette(appearance: &Appearance, system_dark: bool, private: bool) -> Palette {
    let dark = appearance.mode.is_dark(system_dark);
    let base = palette(appearance.theme, dark, appearance.accent);
    if private {
        private_palette(&base, dark)
    } else {
        base
    }
}

/// The palette of a private window: the normal one with a violet band, violet
/// glass and a violet accent, so the window is told apart at a glance. Text,
/// page and popup tokens stay from `base`; the colors are the app's own
/// (a dark and a light variant), not part of a theme.
#[must_use]
pub fn private_palette(base: &Palette, dark: bool) -> Palette {
    let mut p = *base;
    if dark {
        p.band = c("#160d2b");
        p.band_blob_1 = c("rgba(124,77,255,0.30)");
        p.band_blob_2 = c("rgba(168,85,247,0.22)");
        p.glass = c("rgba(139,92,246,0.20)");
        p.glass_border = c("rgba(196,181,253,0.30)");
        p.glass_solid = c("#2a1a4d");
        p.accent = c("#a78bfa");
    } else {
        p.band = c("#e8dffb");
        p.band_blob_1 = c("rgba(124,77,255,0.28)");
        p.band_blob_2 = c("rgba(168,85,247,0.20)");
        p.glass = c("rgba(255,255,255,0.55)");
        p.glass_border = c("rgba(109,63,214,0.30)");
        p.glass_solid = c("#f3edff");
        p.accent = c("#6d3fd6");
    }
    p.accent_text = p.accent;
    p.accent_on = accent_on(p.accent);
    p.accent_soft = p.accent.with_alpha(0.18);
    p.accent_ring = p.accent.with_alpha(0.55);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_appearance_gives_a_new_palette_for_normal_windows_and_keeps_private_rules() {
        let obsidian = Appearance::from_values("obsidian", "dark", "");
        let polar = Appearance::from_values("polar", "dark", "");
        let before = window_palette(&obsidian, true, false);
        let after = window_palette(&polar, true, false);
        assert_eq!(before, palette(ThemeId::Obsidian, true, None));
        assert_eq!(after, palette(ThemeId::Polar, true, None));
        assert_ne!(before.band, after.band);
        // A private window is the theme's palette in violet, whatever the theme.
        let private_before = window_palette(&obsidian, true, true);
        let private_after = window_palette(&polar, true, true);
        assert_eq!(private_before.band, private_after.band);
        assert_ne!(private_after.band, after.band);
        assert_eq!(
            private_after,
            private_palette(&palette(ThemeId::Polar, true, None), true)
        );
        // The mode follows the system only in Auto.
        let auto = Appearance::from_values("obsidian", "auto", "");
        assert_eq!(
            window_palette(&auto, false, false),
            palette(ThemeId::Obsidian, false, None)
        );
        assert_eq!(
            window_palette(&obsidian, false, false),
            palette(ThemeId::Obsidian, true, None)
        );
        // A custom accent reaches normal windows and is replaced by violet in private ones.
        let accent = Appearance::from_values("obsidian", "dark", "#33aa55");
        assert_eq!(window_palette(&accent, true, false).accent.g, 0xaa);
        assert_eq!(
            window_palette(&accent, true, true).accent,
            private_before.accent
        );
    }

    const THEMES: [ThemeId; 3] = [ThemeId::Obsidian, ThemeId::Graphite, ThemeId::Polar];

    #[test]
    fn every_variant_resolves_with_all_tokens_parsed() {
        // `c` falls back to magenta for an unparsable token; none may.
        let bad = Rgba {
            r: 255,
            g: 0,
            b: 255,
            a: 1.0,
        };
        for theme in THEMES {
            for dark in [false, true] {
                let p = palette(theme, dark, None);
                let all = [
                    p.band,
                    p.band_blob_1,
                    p.band_blob_2,
                    p.glass,
                    p.glass_border,
                    p.glass_solid,
                    p.text,
                    p.text_secondary,
                    p.accent,
                    p.accent_on,
                    p.accent_text,
                    p.accent_soft,
                    p.accent_ring,
                    p.divider,
                    p.page_bg,
                    p.dim,
                    p.pop,
                    p.pop_border,
                ];
                assert!(all.iter().all(|x| *x != bad), "{theme:?} dark={dark}");
                // Glass fills are see-through, the solid fallback is not.
                assert!(p.glass.a < 1.0 && p.glass_solid.a == 1.0);
            }
        }
    }

    #[test]
    fn variants_match_the_token_table() {
        let p = palette(ThemeId::Graphite, true, None);
        assert_eq!((p.accent.r, p.accent.g, p.accent.b), (0xd9, 0xa0, 0x66));
        assert_eq!(p.band, Rgba::parse("#101013").unwrap());
        let p = palette(ThemeId::Polar, false, None);
        assert_eq!(p.accent, Rgba::parse("#3a6ea5").unwrap());
        assert_eq!(p.accent_on, Rgba::parse("#ffffff").unwrap());
        let p = palette(ThemeId::Obsidian, false, None);
        assert_eq!(p.accent, Rgba::parse("#000000").unwrap());
        // The six variants are all different.
        let mut bands: Vec<_> = THEMES
            .iter()
            .flat_map(|t| [true, false].map(|d| palette(*t, d, None).band))
            .map(|b| (b.r, b.g, b.b))
            .collect();
        bands.sort_unstable();
        bands.dedup();
        assert_eq!(bands.len(), 6);
    }

    #[test]
    fn parses_hex_and_rgba() {
        assert_eq!(
            Rgba::parse("rgba(245,245,247,.6)").unwrap(),
            Rgba {
                r: 245,
                g: 245,
                b: 247,
                a: 0.6
            }
        );
        assert_eq!(Rgba::parse("#fff").unwrap().r, 255);
        assert!(Rgba::parse("rgba(1,2,3)").is_none());
        assert!(Rgba::parse("rgba(1,2,3,2)").is_none());
        assert!(Rgba::parse("#12345").is_none());
        assert!(Rgba::parse("red").is_none());
        assert!(Rgba::parse("#ééé").is_none());
    }

    #[test]
    fn custom_accent_rederives_only_accent_tokens() {
        let base = palette(ThemeId::Polar, true, None);
        let a = Rgba::parse("#3a6ea5").unwrap();
        let p = palette(ThemeId::Polar, true, Some(a));
        assert_eq!(p.accent, a);
        assert_eq!(p.accent_text, a);
        assert_eq!(p.accent_soft, a.with_alpha(0.18));
        assert_eq!(p.accent_ring, a.with_alpha(0.55));
        // Everything else stays from the theme.
        assert_eq!(p.band, base.band);
        assert_eq!(p.glass, base.glass);
        assert_eq!(p.text, base.text);
        assert_eq!(p.divider, base.divider);
    }

    #[test]
    fn accent_on_follows_luminance() {
        let on = |hex: &str| accent_on(Rgba::parse(hex).unwrap());
        // Bright accents get dark text, dark ones white.
        assert_eq!(on("#ffffff"), Rgba::parse("#111111").unwrap());
        assert_eq!(on("#ffd24a"), Rgba::parse("#111111").unwrap());
        assert_eq!(on("#3a6ea5"), Rgba::parse("#ffffff").unwrap());
        assert_eq!(on("#000000"), Rgba::parse("#ffffff").unwrap());
        // Around the 0.6 limit: grey 152 (0.596) is dark, 154 (0.604) is bright.
        assert_eq!(on("#989898"), Rgba::parse("#ffffff").unwrap());
        assert_eq!(on("#9a9a9a"), Rgba::parse("#111111").unwrap());
        // Derived through the palette too.
        let p = palette(ThemeId::Obsidian, true, Rgba::parse("#ffd24a"));
        assert_eq!(p.accent_on, Rgba::parse("#111111").unwrap());
    }

    #[test]
    fn custom_accent_ignores_its_alpha() {
        let a = Rgba::parse("#3a6ea5").unwrap().with_alpha(0.2);
        let p = palette(ThemeId::Obsidian, true, Some(a));
        assert!((p.accent.a - 1.0).abs() < f32::EPSILON);
        assert_eq!(p.accent_soft.alpha_u8(), 46);
        assert_eq!(p.accent_ring.alpha_u8(), 140);
    }

    #[test]
    fn appearance_from_values_and_bad_values() {
        let a = Appearance::from_values("graphite", "dark", "#3A6EA5");
        assert_eq!(a.theme, ThemeId::Graphite);
        assert_eq!(a.mode, ModeChoice::Dark);
        assert_eq!(a.accent, Rgba::parse("#3a6ea5"));
        // Defaults: obsidian, auto, no accent.
        assert_eq!(
            Appearance::from_values("obsidian", "auto", ""),
            Appearance::default()
        );
        // Bad values fall back to the defaults.
        let bad = Appearance::from_values("pink", "sepia", "red");
        assert_eq!(bad, Appearance::default());
        assert!(ThemeId::parse("pink").is_none());
        assert!(ModeChoice::parse("sepia").is_none());
        assert!(parse_accent("red").is_none());
        assert!(parse_accent("#fff").is_none());
        assert!(parse_accent("#3a6ea5ff").is_none());
        assert!(parse_accent("").is_none());
    }

    #[test]
    fn band_motion_value_is_on_unless_off() {
        assert!(Appearance::default().band_motion);
        for on in ["on", "", "maybe", "ON"] {
            assert!(
                Appearance::default().with_band_motion(on).band_motion,
                "{on}"
            );
        }
        for off in ["off", " OFF "] {
            assert!(
                !Appearance::default().with_band_motion(off).band_motion,
                "{off}"
            );
        }
        // The value does not change the three colour settings.
        let a = Appearance::from_values("polar", "dark", "#3a6ea5").with_band_motion("off");
        assert_eq!(a.theme, ThemeId::Polar);
        assert_eq!(a.mode, ModeChoice::Dark);
        assert_ne!(a, Appearance::from_values("polar", "dark", "#3a6ea5"));
    }

    #[test]
    fn band_motion_runs_only_when_every_condition_is_clear() {
        // setting, reduce motion, low power, visible
        assert!(band_motion_on(true, false, false, true));
        assert!(!band_motion_on(false, false, false, true), "turned off");
        assert!(!band_motion_on(true, true, false, true), "Reduce Motion");
        assert!(!band_motion_on(true, false, true, true), "Low Power Mode");
        assert!(!band_motion_on(true, false, false, false), "window hidden");
        // Every combination other than the all-clear one stops it.
        for bits in 0..16_u8 {
            let (s, r, l, v) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
            assert_eq!(
                band_motion_on(s, r, l, v),
                bits == 0b1001,
                "{s} {r} {l} {v}"
            );
        }
    }

    #[test]
    fn mode_resolution() {
        assert!(ModeChoice::Auto.is_dark(true));
        assert!(!ModeChoice::Auto.is_dark(false));
        assert!(ModeChoice::Dark.is_dark(false));
        assert!(!ModeChoice::Light.is_dark(true));
    }

    #[test]
    fn a_private_window_is_violet_and_keeps_text_and_page_colors() {
        for dark in [false, true] {
            let base = palette(ThemeId::Obsidian, dark, None);
            let p = private_palette(&base, dark);
            assert_ne!(p.band, base.band);
            assert_ne!(p.accent, base.accent);
            assert!(p.band.b > p.band.g, "the band leans violet");
            assert_eq!(
                (p.text, p.page_bg, p.pop, p.divider),
                (base.text, base.page_bg, base.pop, base.divider)
            );
            let bad = Rgba {
                r: 255,
                g: 0,
                b: 255,
                a: 1.0,
            };
            for t in [
                p.band,
                p.band_blob_1,
                p.band_blob_2,
                p.glass,
                p.glass_border,
                p.glass_solid,
                p.accent,
            ] {
                assert_ne!(t, bad, "every private token parsed");
            }
        }
    }
}
