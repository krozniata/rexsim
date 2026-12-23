pub struct Palette {
    pub chip: &'static str,
    pub accent: &'static str,
    pub dim: &'static str,
    pub text: &'static str,
    pub frame: &'static str,
    pub err: &'static str,
    pub upgrade: &'static str,
}

// Zinc neutrals, as in shadcn/ui; the accent is the foreground.
pub const DARK: Palette = Palette {
    chip: "48;2;39;39;42",
    accent: "38;2;250;250;250",
    dim: "38;2;161;161;170",
    text: "38;2;250;250;250",
    frame: "38;2;63;63;70",
    err: "38;2;239;68;68",
    upgrade: "38;2;34;197;94",
};

pub const LIGHT: Palette = Palette {
    chip: "48;2;244;244;245",
    accent: "38;2;9;9;11",
    dim: "38;2;113;113;122",
    text: "38;2;9;9;11",
    frame: "38;2;228;228;231",
    err: "38;2;220;38;38",
    upgrade: "38;2;22;163;74",
};

pub fn sgr(params: &[&str]) -> String {
    format!("\x1b[0;{}m", params.join(";"))
}

/// Between two of a palette's foreground colors; t is 0 to 1.
pub fn blend(from: &str, to: &str, t: f64) -> String {
    let rgb = |s: &str| s.split(';').skip(2).map(|n| n.parse().unwrap_or(0.0)).collect::<Vec<f64>>();
    let mix: Vec<String> = rgb(from).iter().zip(rgb(to)).map(|(a, b)| (a + (b - a) * t).round().to_string()).collect();
    format!("38;2;{}", mix.join(";"))
}

pub type Rgb = [u8; 3];

/// Each channel has one to four hex digits, as in rgb:1e1e/1e1e/2020.
pub fn color_of(spec: &str) -> Option<Rgb> {
    let rest = spec.strip_prefix("rgb:")?;
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut c = [0u8; 3];
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || p.len() > 4 || !p.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(p, 16).ok()? as f64;
        let max = (1u32 << (4 * p.len())) as f64 - 1.0;
        c[i] = (v / max * 255.0).round() as u8;
    }
    Some(c)
}

pub fn luminance(c: Rgb) -> f64 {
    (0.2126 * c[0] as f64 + 0.7152 * c[1] as f64 + 0.0722 * c[2] as f64) / 255.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_colors() {
        assert_eq!(color_of("rgb:ffff/0000/8080"), Some([255, 0, 128]));
        assert_eq!(color_of("rgb:f/0/8"), Some([255, 0, 136]));
        assert_eq!(color_of("nope"), None);
        assert_eq!(color_of("rgb:zz/00/00"), None);
    }
}
