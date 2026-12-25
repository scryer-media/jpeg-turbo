//! What kind of JPEG a file is, read from its markers. It is only used to sort
//! files into groups; both decoders read the headers themselves.

#[derive(Clone, Debug, Default)]
pub struct Frame {
    /// The name of the frame type, from its marker.
    pub coding: &'static str,
    pub precision: u8,
    pub width: usize,
    pub height: usize,
    /// Horizontal and vertical sampling factors, for each component.
    pub sampling: Vec<(u8, u8)>,
    pub restart: usize,
    /// The colour transform an Adobe marker names.
    pub adobe: Option<u8>,
    /// How many components the first scan has.
    pub in_first_scan: usize,
}

impl Frame {
    /// Reads the markers up to the first scan.
    pub fn read(file: &[u8]) -> Self {
        let mut frame = Self {
            coding: "no frame",
            ..Self::default()
        };
        let mut at = 2;
        while let Some(&[start, marker]) = file.get(at..at + 2) {
            // Fill bytes, and what a damaged file has between its segments.
            if start != 0xFF || marker == 0xFF || marker == 0 {
                at += 1;
                continue;
            }
            if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
                at += 2;
                continue;
            }
            let Some(&[high, low]) = file.get(at + 2..at + 4) else {
                break;
            };
            let end = at + 2 + usize::from(u16::from_be_bytes([high, low]));
            let Some(body) = file.get(at + 4..end) else {
                break;
            };
            match marker {
                0xC4 | 0xC8 | 0xCC => {}
                0xC0..=0xCF => frame.read_frame(marker, body),
                0xDD if body.len() >= 2 => frame.restart = be16(body, 0),
                0xEE if body.starts_with(b"Adobe") => frame.adobe = body.get(11).copied(),
                0xDA => {
                    frame.in_first_scan = body.first().map_or(0, |&n| usize::from(n));
                    break;
                }
                0xD9 => break,
                _ => {}
            }
            at = end;
        }
        frame
    }

    /// Whether a component is in no scan, or in a progressive file in none that
    /// has its means. libjpeg-turbo says nothing of that and leaves the component
    /// grey; to this crate such a file is cut short.
    pub fn lacks_a_component(file: &[u8]) -> bool {
        let mut missing: Vec<u8> = Vec::new();
        let mut at = 2;
        while let Some(&[start, marker]) = file.get(at..at + 2) {
            // The data of a scan is passed over as what is between segments.
            if start != 0xFF || matches!(marker, 0 | 0xFF) {
                at += 1;
                continue;
            }
            match marker {
                0x01 | 0xD0..=0xD8 => {
                    at += 2;
                    continue;
                }
                0xD9 => break,
                _ => {}
            }
            let Some(&[high, low]) = file.get(at + 2..at + 4) else {
                break;
            };
            let end = at + 2 + usize::from(u16::from_be_bytes([high, low]));
            let Some(body) = file.get(at + 4..end) else {
                break;
            };
            match marker {
                0xC4 | 0xC8 | 0xCC => {}
                0xC0..=0xCF if body.len() > 6 => {
                    let components = body[6..].chunks_exact(3).take(usize::from(body[5]));
                    missing = components.map(|component| component[0]).collect();
                }
                0xDA if !body.is_empty() => {
                    let (scan, rest) = body[1..]
                        .as_chunks::<2>()
                        .0
                        .split_at(usize::from(body[0]).min((body.len() - 1) / 2));
                    if rest.first().is_none_or(|spectral| spectral[0] == 0) {
                        missing.retain(|id| scan.iter().all(|[of, _]| of != id));
                    }
                }
                _ => {}
            }
            at = end;
        }
        !missing.is_empty()
    }

    fn read_frame(&mut self, marker: u8, body: &[u8]) {
        self.coding = match marker {
            0xC0 => "baseline",
            0xC1 => "extended",
            0xC2 => "progressive",
            0xC3 => "lossless",
            0xC9 | 0xCA | 0xCB | 0xCD | 0xCE | 0xCF => "arithmetic",
            _ => "hierarchical",
        };
        if body.len() < 6 {
            return;
        }
        self.precision = body[0];
        self.height = be16(body, 1);
        self.width = be16(body, 3);
        self.sampling = body[6..]
            .chunks_exact(3)
            .take(usize::from(body[5]))
            .map(|component| (component[1] >> 4, component[1] & 15))
            .collect();
    }

    pub fn sampling_name(&self) -> String {
        match self.sampling[..] {
            [] => "no components".into(),
            [(1, 1)] => "grey".into(),
            [(1, 1), (1, 1), (1, 1)] => "4:4:4".into(),
            [(2, 1), (1, 1), (1, 1)] => "4:2:2".into(),
            [(2, 2), (1, 1), (1, 1)] => "4:2:0".into(),
            [(1, 2), (1, 1), (1, 1)] => "4:4:0".into(),
            [(4, 1), (1, 1), (1, 1)] => "4:1:1".into(),
            _ => {
                let factors: Vec<String> = self
                    .sampling
                    .iter()
                    .map(|(h, v)| format!("{h}x{v}"))
                    .collect();
                factors.join(",")
            }
        }
    }

    /// The group the file is reported in.
    pub fn kind(&self) -> String {
        let mut kind = format!("{} {}", self.coding, self.sampling_name());
        if self.sampling.len() == 4 {
            kind.push_str(match self.adobe {
                Some(2) => " YCCK",
                _ => " CMYK",
            });
        }
        if self.precision != 8 && self.precision != 0 {
            kind.push_str(&format!(" {} bits", self.precision));
        }
        if self.coding == "baseline" && self.in_first_scan < self.sampling.len() {
            kind.push_str(" not interleaved");
        }
        kind
    }
}

fn be16(bytes: &[u8], at: usize) -> usize {
    usize::from(u16::from_be_bytes([bytes[at], bytes[at + 1]]))
}
