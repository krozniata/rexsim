pub struct Palette {
    pub chip: &'static str,
    pub accent: &'static str,
    pub android: &'static str,
    pub dim: &'static str,
    pub text: &'static str,
    pub frame: &'static str,
    pub err: &'static str,
    pub upgrade: &'static str,
}

pub const DARK: Palette = Palette {
    chip: "48;2;50;50;55",
    accent: "38;2;10;132;255",
    android: "38;2;61;220;132",
    dim: "38;2;142;142;147",
    text: "38;2;235;235;240",
    frame: "38;2;72;72;78",
    err: "38;2;255;69;58",
    upgrade: "38;2;61;220;132",
};

pub const LIGHT: Palette = Palette {
    chip: "48;2;222;222;228",
    accent: "38;2;0;122;255",
    android: "38;2;20;160;90",
    dim: "38;2;142;142;147",
    text: "38;2;28;28;30",
    frame: "38;2;199;199;204",
    err: "38;2;255;59;48",
    upgrade: "38;2;20;160;90",
};

pub fn sgr(params: &[&str]) -> String {
    format!("\x1b[0;{}m", params.join(";"))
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
