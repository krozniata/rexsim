/// What a device displays: one colour on the half by its top edge, another on
/// the rest, so a picture tells which way up it is.
#[derive(Clone, Copy, PartialEq)]
pub struct Picture {
    pub top: [u8; 3],
    pub bottom: [u8; 3],
}

impl Picture {
    /// RGB pixels, turned quarter turns clockwise.
    pub fn rgb(&self, width: usize, height: usize, turns: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(width * height * 3);
        for y in 0..height {
            for x in 0..width {
                let top = match turns {
                    0 => y < height / 2,
                    1 => x >= width / 2,
                    2 => y >= height / 2,
                    _ => x < width / 2,
                };
                out.extend(if top { self.top } else { self.bottom });
            }
        }
        out
    }
}
