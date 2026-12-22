use ponte_core::{Color, TokenCategory, TokenMatch, TokenMatchVerdict, TokenTier};

use crate::workspace::DesignSystemWorkspace;

const DRIFT_COLOR_DE: f32 = 3.0;
const DRIFT_DIM_PX: f32 = 2.0;

/// Parse `#rgb`, `#rrggbb`, `#rrggbbaa`, `transparent`, `rgb(...)`, `rgba(...)`, `hsl(...)`, or `hsla(...)`.
pub fn parse_color(input: &str) -> Option<Color> {
    let s = input.trim();
    if s.eq_ignore_ascii_case("transparent") {
        return Some(Color::new(0.0, 0.0, 0.0, 0.0));
    }
    if s.starts_with('#') {
        return Color::from_hex(s).ok();
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|r| r.strip_suffix(')'))
    {
        let (channels_str, alpha_str) = if let Some((c, a)) = inner.split_once('/') {
            (c.trim(), Some(a.trim()))
        } else {
            (inner.trim(), None)
        };
        let parts: Vec<&str> = if channels_str.contains(',') {
            channels_str.split(',').map(str::trim).collect()
        } else {
            channels_str.split_whitespace().collect()
        };
        if parts.len() < 3 {
            return None;
        }
        let r = parse_rgb_channel(parts[0])?;
        let g = parse_rgb_channel(parts[1])?;
        let b = parse_rgb_channel(parts[2])?;
        let a = if let Some(a_raw) = alpha_str {
            parse_alpha(a_raw)?
        } else if parts.len() >= 4 {
            parse_alpha(parts[3])?
        } else {
            1.0
        };
        return Some(Color::new(r, g, b, a));
    }
    if let Some(inner) = lower
        .strip_prefix("hsla(")
        .or_else(|| lower.strip_prefix("hsl("))
        .and_then(|r| r.strip_suffix(')'))
    {
        let (channels_str, alpha_str) = if let Some((c, a)) = inner.split_once('/') {
            (c.trim(), Some(a.trim()))
        } else {
            (inner.trim(), None)
        };
        let parts: Vec<&str> = if channels_str.contains(',') {
            channels_str.split(',').map(str::trim).collect()
        } else {
            channels_str.split_whitespace().collect()
        };
        if parts.len() < 3 {
            return None;
        }
        let h = parts[0]
            .trim_end_matches("deg")
            .parse::<f32>()
            .ok()?
            .rem_euclid(360.0);
        let sat = parts[1].strip_suffix('%')?.parse::<f32>().ok()? / 100.0;
        let lit = parts[2].strip_suffix('%')?.parse::<f32>().ok()? / 100.0;
        if !(h.is_finite() && sat.is_finite() && lit.is_finite()) {
            return None;
        }
        let a = if let Some(a_raw) = alpha_str {
            parse_alpha(a_raw)?
        } else if parts.len() >= 4 {
            parse_alpha(parts[3])?
        } else {
            1.0
        };
        let (r, g, b) = hsl_to_rgb(h, sat.clamp(0.0, 1.0), lit.clamp(0.0, 1.0));
        return Some(Color::new(r, g, b, a));
    }
    None
}

fn parse_rgb_channel(s: &str) -> Option<f32> {
    if let Some(p) = s.strip_suffix('%') {
        let v = p.trim().parse::<f32>().ok()?;
        v.is_finite().then(|| (v / 100.0).clamp(0.0, 1.0))
    } else {
        let v = s.trim().parse::<f32>().ok()?;
        v.is_finite().then(|| (v / 255.0).clamp(0.0, 1.0))
    }
}

fn parse_alpha(s: &str) -> Option<f32> {
    if let Some(p) = s.strip_suffix('%') {
        let v = p.trim().parse::<f32>().ok()?;
        v.is_finite().then(|| (v / 100.0).clamp(0.0, 1.0))
    } else {
        let v = s.trim().parse::<f32>().ok()?;
        v.is_finite().then(|| v.clamp(0.0, 1.0))
    }
}

fn hsl_to_rgb(h_deg: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let h = h_deg / 60.0;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r1, g1, b1) = if h < 1.0 {
        (c, x, 0.0)
    } else if h < 2.0 {
        (x, c, 0.0)
    } else if h < 3.0 {
        (0.0, c, x)
    } else if h < 4.0 {
        (0.0, x, c)
    } else if h < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = l - c * 0.5;
    (r1 + m, g1 + m, b1 + m)
}

/// Parse `16px` or `1rem` into pixels using `root_font_size`.
pub fn parse_dimension_px(input: &str, root_font_size: f32) -> Option<f32> {
    let s = input.trim().to_ascii_lowercase();
    let val = if let Some(v) = s.strip_suffix("px") {
        v.trim().parse::<f32>().ok()?
    } else if let Some(v) = s.strip_suffix("rem") {
        v.trim().parse::<f32>().ok()? * root_font_size
    } else {
        s.parse::<f32>().ok()?
    };
    val.is_finite().then_some(val)
}

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Convert sRGB `[0, 1]` to CIE Lab (D65 reference white).
pub fn srgb_to_lab(c: Color) -> (f64, f64, f64) {
    let r = srgb_to_linear(f64::from(c.r.clamp(0.0, 1.0)));
    let g = srgb_to_linear(f64::from(c.g.clamp(0.0, 1.0)));
    let b = srgb_to_linear(f64::from(c.b.clamp(0.0, 1.0)));

    let x = (r * 0.4124564 + g * 0.3575761 + b * 0.1804375) / 0.95047;
    let y = (r * 0.2126729 + g * 0.7151522 + b * 0.0721750) / 1.00000;
    let z = (r * 0.0193339 + g * 0.1191920 + b * 0.9503041) / 1.08883;

    let f = |t: f64| -> f64 {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let fx = f(x);
    let fy = f(y);
    let fz = f(z);
    (116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz))
}

/// Standard CIEDE2000 perceptual color difference between two CIE Lab colors.
pub fn delta_e_2000_lab(lab1: (f64, f64, f64), lab2: (f64, f64, f64)) -> f64 {
    let (l1, a1, b1) = lab1;
    let (l2, a2, b2) = lab2;

    let c1 = (a1 * a1 + b1 * b1).sqrt();
    let c2 = (a2 * a2 + b2 * b2).sqrt();
    let c_bar = 0.5 * (c1 + c2);
    let c_bar7 = c_bar.powi(7);
    let g = 0.5 * (1.0 - (c_bar7 / (c_bar7 + 25.0_f64.powi(7))).sqrt());

    let a1p = (1.0 + g) * a1;
    let a2p = (1.0 + g) * a2;
    let c1p = (a1p * a1p + b1 * b1).sqrt();
    let c2p = (a2p * a2p + b2 * b2).sqrt();

    let h_deg = |a: f64, b: f64| -> f64 {
        if a == 0.0 && b == 0.0 {
            0.0
        } else {
            let deg = b.atan2(a).to_degrees();
            if deg >= 0.0 { deg } else { deg + 360.0 }
        }
    };
    let h1p = h_deg(a1p, b1);
    let h2p = h_deg(a2p, b2);

    let dlp = l2 - l1;
    let dcp = c2p - c1p;
    let dhp_deg = if c1p * c2p == 0.0 {
        0.0
    } else if (h2p - h1p).abs() <= 180.0 {
        h2p - h1p
    } else if h2p - h1p > 180.0 {
        h2p - h1p - 360.0
    } else {
        h2p - h1p + 360.0
    };
    let dhp = 2.0 * (c1p * c2p).sqrt() * (dhp_deg.to_radians() * 0.5).sin();

    let lp_bar = 0.5 * (l1 + l2);
    let cp_bar = 0.5 * (c1p + c2p);
    let hp_bar = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        0.5 * (h1p + h2p)
    } else if h1p + h2p < 360.0 {
        0.5 * (h1p + h2p + 360.0)
    } else {
        0.5 * (h1p + h2p - 360.0)
    };

    let t = 1.0 - 0.17 * (hp_bar - 30.0).to_radians().cos()
        + 0.24 * (2.0 * hp_bar).to_radians().cos()
        + 0.32 * (3.0 * hp_bar + 6.0).to_radians().cos()
        - 0.20 * (4.0 * hp_bar - 63.0).to_radians().cos();

    let d_theta = 30.0 * (-((hp_bar - 275.0) / 25.0).powi(2)).exp();
    let cp_bar7 = cp_bar.powi(7);
    let rc = 2.0 * (cp_bar7 / (cp_bar7 + 25.0_f64.powi(7))).sqrt();
    let l50 = (lp_bar - 50.0).powi(2);
    let sl = 1.0 + (0.015 * l50) / (20.0 + l50).sqrt();
    let sc = 1.0 + 0.045 * cp_bar;
    let sh = 1.0 + 0.015 * cp_bar * t;
    let rt = -(2.0 * d_theta).to_radians().sin() * rc;

    let dl = dlp / sl;
    let dc = dcp / sc;
    let dh = dhp / sh;
    (dl * dl + dc * dc + dh * dh + rt * dc * dh).sqrt()
}

pub fn delta_e_2000(c1: Color, c2: Color) -> f32 {
    let rgb_de = delta_e_2000_lab(srgb_to_lab(c1), srgb_to_lab(c2));
    // Include alpha delta weighted softly so transparent overlays don't match opaque fills.
    let alpha_pen = ((c1.a - c2.a).abs() * 25.0) as f64;
    (rgb_de + alpha_pen) as f32
}

pub fn match_color(workspace: &DesignSystemWorkspace, target: Color) -> TokenMatch {
    let observed = target.to_hex_rgba();
    let mut best_sem: Option<(&ponte_core::DesignToken, f32)> = None;
    let mut best_core: Option<(&ponte_core::DesignToken, f32)> = None;

    for tok in &workspace.tokens {
        if tok.category != TokenCategory::Color {
            continue;
        }
        let Some(tc) = parse_color(&tok.value) else {
            continue;
        };
        let d = delta_e_2000(target, tc);
        if tok.tier == TokenTier::Core {
            if best_core.is_none_or(|(prev, bd)| {
                d < bd - 1e-5 || ((d - bd).abs() <= 1e-5 && tok.path < prev.path)
            }) {
                best_core = Some((tok, d));
            }
        } else if best_sem.is_none_or(|(prev, bd)| {
            d < bd - 1e-5 || ((d - bd).abs() <= 1e-5 && tok.path < prev.path)
        }) {
            best_sem = Some((tok, d));
        }
    }

    if let Some((tok, d)) = best_sem
        && d <= 0.25
    {
        return TokenMatch {
            observed,
            verdict: TokenMatchVerdict::ExactSemantic,
            token_path: Some(tok.path.clone()),
            css_var: tok.css_var.clone(),
            tailwind_class: tok.tailwind_class.clone(),
            token_value: Some(tok.value.clone()),
            distance: Some(d),
        };
    }
    if let Some((core, cd)) = best_core
        && cd <= 0.25
    {
        return TokenMatch {
            observed,
            verdict: TokenMatchVerdict::CoreOnly,
            token_path: Some(core.path.clone()),
            css_var: core.css_var.clone(),
            tailwind_class: core.tailwind_class.clone(),
            token_value: Some(core.value.clone()),
            distance: Some(cd),
        };
    }
    if let Some((tok, d)) = best_sem {
        let verdict = if d <= DRIFT_COLOR_DE {
            TokenMatchVerdict::NearDrift
        } else {
            TokenMatchVerdict::Untracked
        };
        return TokenMatch {
            observed,
            verdict,
            token_path: Some(tok.path.clone()),
            css_var: tok.css_var.clone(),
            tailwind_class: tok.tailwind_class.clone(),
            token_value: Some(tok.value.clone()),
            distance: Some((d * 100.0).round() / 100.0),
        };
    }

    TokenMatch {
        observed,
        verdict: TokenMatchVerdict::Untracked,
        token_path: None,
        css_var: None,
        tailwind_class: None,
        token_value: None,
        distance: None,
    }
}

pub fn match_dimension(
    workspace: &DesignSystemWorkspace,
    category: TokenCategory,
    px: f32,
) -> TokenMatch {
    let observed = if (px - px.round()).abs() < 0.01 {
        format!("{}px", px.round() as i32)
    } else {
        format!("{px:.2}px")
    };
    let rfs = workspace.platform.root_font_size;
    let mut best_sem: Option<(&ponte_core::DesignToken, f32)> = None;
    let mut best_core: Option<(&ponte_core::DesignToken, f32)> = None;

    for tok in &workspace.tokens {
        if tok.category != category {
            continue;
        }
        let Some(tpx) = parse_dimension_px(&tok.value, rfs) else {
            continue;
        };
        let d = (px - tpx).abs();
        if tok.tier == TokenTier::Core {
            if best_core.is_none_or(|(prev, bd)| {
                d < bd - 1e-5 || ((d - bd).abs() <= 1e-5 && tok.path < prev.path)
            }) {
                best_core = Some((tok, d));
            }
        } else if best_sem.is_none_or(|(prev, bd)| {
            d < bd - 1e-5 || ((d - bd).abs() <= 1e-5 && tok.path < prev.path)
        }) {
            best_sem = Some((tok, d));
        }
    }

    if let Some((tok, d)) = best_sem
        && d <= 0.1
    {
        return TokenMatch {
            observed,
            verdict: TokenMatchVerdict::ExactSemantic,
            token_path: Some(tok.path.clone()),
            css_var: tok.css_var.clone(),
            tailwind_class: tok.tailwind_class.clone(),
            token_value: Some(tok.value.clone()),
            distance: Some(d),
        };
    }
    if let Some((core, cd)) = best_core
        && cd <= 0.1
    {
        return TokenMatch {
            observed,
            verdict: TokenMatchVerdict::CoreOnly,
            token_path: Some(core.path.clone()),
            css_var: core.css_var.clone(),
            tailwind_class: core.tailwind_class.clone(),
            token_value: Some(core.value.clone()),
            distance: Some(cd),
        };
    }
    if let Some((tok, d)) = best_sem {
        let verdict = if d <= DRIFT_DIM_PX {
            TokenMatchVerdict::NearDrift
        } else {
            TokenMatchVerdict::Untracked
        };
        return TokenMatch {
            observed,
            verdict,
            token_path: Some(tok.path.clone()),
            css_var: tok.css_var.clone(),
            tailwind_class: tok.tailwind_class.clone(),
            token_value: Some(tok.value.clone()),
            distance: Some((d * 100.0).round() / 100.0),
        };
    }

    TokenMatch {
        observed,
        verdict: TokenMatchVerdict::Untracked,
        token_path: None,
        css_var: None,
        tailwind_class: None,
        token_value: None,
        distance: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ciede2000_matches_sharma_reference_pairs() {
        // Sharma, Wu, Dalal (2005) standard test pairs.
        let d1 = delta_e_2000_lab((50.0, 2.6772, -79.7751), (50.0, 0.0, -82.7485));
        assert!((d1 - 2.0425).abs() < 0.001, "got {d1}");

        let d2 = delta_e_2000_lab((50.0, 3.1571, -77.2803), (50.0, 0.0, -82.7485));
        assert!((d2 - 2.8615).abs() < 0.001, "got {d2}");

        let d3 = delta_e_2000_lab((50.0, 2.8361, -74.0200), (50.0, 0.0, -82.7485));
        assert!((d3 - 3.4412).abs() < 0.001, "got {d3}");
    }

    #[test]
    fn parses_rgba_and_dimensions() {
        let c = parse_color("rgba(25, 31, 39, 0.3)").unwrap();
        assert!((c.a - 0.3).abs() < 0.001);
        assert_eq!(parse_dimension_px("2.5rem", 16.0), Some(40.0));
        assert_eq!(parse_dimension_px("14px", 16.0), Some(14.0));
    }

    #[test]
    fn parses_css_color4_and_breaks_ties_deterministically() {
        let t = parse_color("transparent").unwrap();
        assert_eq!(t.a, 0.0);
        let sp = parse_color("rgb(0 128 255 / 50%)").unwrap();
        assert!((sp.b - 1.0).abs() < 0.01);
        assert!((sp.a - 0.5).abs() < 0.01);
        let h = parse_color("hsl(240 100% 50%)").unwrap();
        assert!(h.b > 0.99 && h.r < 0.01 && h.g < 0.01);

        let mut ws = DesignSystemWorkspace::new();
        for p in ["spacing.stack.md", "spacing.inset.md"] {
            ws.tokens.push(ponte_core::DesignToken {
                path: p.into(),
                css_var: None,
                tailwind_class: None,
                tier: TokenTier::Semantic,
                category: TokenCategory::Spacing,
                value: "16px".into(),
                description: None,
                usage: None,
                source: "test".into(),
            });
        }
        let m = match_dimension(&ws, TokenCategory::Spacing, 16.0);
        assert_eq!(m.token_path.as_deref(), Some("spacing.inset.md"));
    }

    #[test]
    fn core_only_matches_without_semantic_and_returns_core_fields() {
        let mut ws = DesignSystemWorkspace::new();
        ws.tokens.push(ponte_core::DesignToken {
            path: "blue.500".into(),
            css_var: Some("--blue-500".into()),
            tailwind_class: Some("bg-blue-500".into()),
            tier: TokenTier::Core,
            category: TokenCategory::Color,
            value: "#0055ff".into(),
            description: None,
            usage: None,
            source: "test".into(),
        });
        let m = match_color(&ws, Color::from_hex("#0055ff").unwrap());
        assert_eq!(m.verdict, TokenMatchVerdict::CoreOnly);
        assert_eq!(m.css_var.as_deref(), Some("--blue-500"));
        assert_eq!(m.tailwind_class.as_deref(), Some("bg-blue-500"));
        assert!(m.distance.unwrap() < 0.01);
    }

    #[test]
    fn rejects_non_finite_dimensions_and_colors() {
        assert!(parse_dimension_px("nanpx", 16.0).is_none());
        assert!(parse_dimension_px("infrem", 16.0).is_none());
        assert!(parse_color("rgb(nan,0,0)").is_none());
        for bad in ["hsl(nan, 50%, 50%)", "hsl(inf, 50%, 50%)", "hsl(0, nan%, 50%)", "hsl(0, 50%, nan%)"] {
            assert!(parse_color(bad).is_none(), "{bad}");
        }
        assert!(parse_color("rgba(10, 20, 30, nan)").is_none());
    }
}
