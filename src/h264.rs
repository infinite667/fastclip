//! Small H.264 bitstream helpers: Annex B splitting and `avcC` building.

/// Calls `f` for every NAL unit in an Annex B stream, without start codes.
pub fn for_each_nal<'a>(data: &'a [u8], mut f: impl FnMut(&'a [u8])) {
    let n = data.len();
    let mut i = 0;
    let mut start = None;
    while i + 3 <= n {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            if let Some(s) = start {
                emit(&data[s..i], &mut f);
            }
            start = Some(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    if let Some(s) = start {
        emit(&data[s..], &mut f);
    }
}

fn emit<'a>(mut nal: &'a [u8], f: &mut impl FnMut(&'a [u8])) {
    // Zeroes before the next start code belong to the start code.
    while let [rest @ .., 0] = nal {
        nal = rest;
    }
    if !nal.is_empty() {
        f(nal);
    }
}

#[derive(Default, Clone, PartialEq, Debug)]
pub struct ParamSets {
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}

impl ParamSets {
    pub fn ready(&self) -> bool {
        self.sps.len() >= 4 && !self.pps.is_empty()
    }

    /// Picks up SPS/PPS from an Annex B sequence header.
    pub fn absorb(&mut self, annexb: &[u8]) {
        for_each_nal(annexb, |n| self.take(n));
    }

    fn take(&mut self, nal: &[u8]) {
        match nal[0] & 0x1f {
            7 if self.sps != nal => self.sps = nal.to_vec(),
            8 if self.pps != nal => self.pps = nal.to_vec(),
            _ => {}
        }
    }

    pub fn avcc(&self) -> Vec<u8> {
        let mut v = vec![1, self.sps[1], self.sps[2], self.sps[3], 0xff, 0xe1];
        v.extend((self.sps.len() as u16).to_be_bytes());
        v.extend(&self.sps);
        v.push(1);
        v.extend((self.pps.len() as u16).to_be_bytes());
        v.extend(&self.pps);
        if matches!(self.sps[1], 100 | 110 | 122 | 144) {
            // High profile extension: 4:2:0, 8 bit, no SPS extensions.
            v.extend([0xfd, 0xf8, 0xf8, 0]);
        }
        v
    }
}

/// Converts one Annex B access unit into length-prefixed form, moving parameter sets into `ps`.
/// Returns whether the unit is a keyframe (contains an IDR slice).
pub fn to_length_prefixed(annexb: &[u8], out: &mut Vec<u8>, ps: &mut ParamSets) -> bool {
    out.clear();
    let mut key = false;
    for_each_nal(annexb, |nal| match nal[0] & 0x1f {
        7 | 8 => ps.take(nal),
        9 | 12 => {} // access unit delimiter, filler
        t => {
            key |= t == 5;
            out.extend((nal.len() as u32).to_be_bytes());
            out.extend(nal);
        }
    });
    key
}
