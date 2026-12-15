use crate::device::{Device, Platform};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Header { platform: Platform, count: usize },
    Device(usize),
}

pub fn platform_name(p: Platform) -> &'static str {
    match p {
        Platform::Ios => "iOS",
        Platform::Android => "Android",
        Platform::Vega => "Vega",
    }
}

/// Plainly when all one platform. Devices must already be grouped by platform.
pub fn group_entries(devices: &[&Device]) -> Vec<Entry> {
    let mut platforms: Vec<Platform> = Vec::new();
    for d in devices {
        if !platforms.contains(&d.platform) {
            platforms.push(d.platform);
        }
    }
    if platforms.len() < 2 {
        return (0..devices.len()).map(Entry::Device).collect();
    }
    let mut out = Vec::new();
    for p in platforms {
        out.push(Entry::Header { platform: p, count: devices.iter().filter(|d| d.platform == p).count() });
        for (i, d) in devices.iter().enumerate() {
            if d.platform == p {
                out.push(Entry::Device(i));
            }
        }
    }
    out
}

pub fn entry_of(list: &[Entry], i: usize) -> usize {
    list.iter().position(|e| *e == Entry::Device(i)).unwrap_or(0)
}

/// Scrolling up to a group's first device brings its header along.
pub fn scroll_to(list: &[Entry], k: usize, offset: usize, visible: usize) -> usize {
    if k >= offset + visible {
        return k + 1 - visible;
    }
    if k >= offset {
        return offset;
    }
    let mut first = k;
    while first > 0 && !matches!(list[first - 1], Entry::Device(_)) {
        first -= 1;
    }
    if k - first < visible { first } else { k }
}
