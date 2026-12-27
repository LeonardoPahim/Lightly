//! Makes a dimmed copy of a Windows HDR color profile. Such a profile carries an `MHC2` tag: a color matrix and one
//! lookup table per channel (PQ in, PQ out) that the graphics card applies to the finished picture. Scaling the
//! light in those tables dims everything, HDR games and videos included. The rest of the profile stays as it is.

const LUT_LEN: usize = 1024;
const MATRIX_AT: usize = 36;
const LUTS_AT: usize = MATRIX_AT + 48;

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(o..o.checked_add(4)?)?.try_into().ok()?))
}

/// An s15Fixed16 number.
fn fixed_at(b: &[u8], o: usize) -> Option<f64> {
    Some(u32_at(b, o)? as i32 as f64 / 65536.0)
}

fn put(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_be_bytes());
}

/// PQ (SMPTE ST 2084): light as a fraction of 10,000 nits -> signal.
fn pq(y: f64) -> f64 {
    let p = y.max(0.0).powf(0.1593017578125);
    ((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p)).powf(78.84375)
}

fn pq_inverse(e: f64) -> f64 {
    let p = e.max(0.0).powf(1.0 / 78.84375);
    ((p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p)).powf(1.0 / 0.1593017578125)
}

/// Position of the MHC2 entry in the tag table.
fn mhc2_entry(b: &[u8]) -> Option<usize> {
    let count = u32_at(b, 128)?.min(200) as usize;
    (0..count).map(|i| 132 + 12 * i).find(|&o| b.get(o..o + 4) == Some(b"MHC2"))
}

fn lut(b: &[u8], tag: usize, channel: usize) -> Option<Vec<f64>> {
    let len = u32_at(b, tag + 8)? as usize;
    if !(2..=4096).contains(&len) {
        return None;
    }
    let start = tag + u32_at(b, tag + 24 + 4 * channel)? as usize + 8;
    (0..len).map(|i| fixed_at(b, start + 4 * i)).collect()
}

fn sample(lut: &[f64], x: f64) -> f64 {
    let p = x.clamp(0.0, 1.0) * (lut.len() - 1) as f64;
    let i = (p as usize).min(lut.len() - 2);
    lut[i] + (lut[i + 1] - lut[i]) * (p - i as f64)
}

/// `profile` with all light multiplied by `scale` (0..=1), or None when it isn't a usable HDR profile.
pub fn dim(profile: &[u8], scale: f64) -> Option<Vec<u8>> {
    let entry = mhc2_entry(profile)?;
    let tag = u32_at(profile, entry + 4)? as usize;
    let luts = [lut(profile, tag, 0)?, lut(profile, tag, 1)?, lut(profile, tag, 2)?];

    let lut_bytes = 8 + 4 * LUT_LEN;
    let mut new = vec![0u8; LUTS_AT + 3 * lut_bytes];
    // Signature, reserved, (entry count), minimum and peak luminance.
    new[..20].copy_from_slice(profile.get(tag..tag + 20)?);
    put(&mut new, 8, LUT_LEN as u32);
    put(&mut new, 20, MATRIX_AT as u32);
    match u32_at(profile, tag + 20)? as usize {
        0 => [0, 5, 10].iter().for_each(|i| put(&mut new, MATRIX_AT + 4 * i, 1 << 16)),
        m => new[MATRIX_AT..LUTS_AT].copy_from_slice(profile.get(tag + m..tag + m + 48)?),
    }
    for (channel, old) in luts.iter().enumerate() {
        let at = LUTS_AT + channel * lut_bytes;
        put(&mut new, 24 + 4 * channel, at as u32);
        new[at..at + 4].copy_from_slice(b"sf32");
        for i in 0..LUT_LEN {
            let light = scale * pq_inverse(sample(old, i as f64 / (LUT_LEN - 1) as f64).clamp(0.0, 1.0));
            // pq(0) is a hair above 0; black must stay exactly black.
            let signal = if light <= 0.0 { 0.0 } else { pq(light).clamp(0.0, 1.0) };
            put(&mut new, at + 8 + 4 * i, (signal * 65536.0).round() as u32);
        }
    }

    let mut out = profile.to_vec();
    out.resize(out.len().next_multiple_of(4), 0);
    let at = out.len();
    out.extend_from_slice(&new);
    put(&mut out, entry + 4, at as u32);
    put(&mut out, entry + 8, new.len() as u32);
    let size = out.len() as u32;
    put(&mut out, 0, size);
    out[84..100].fill(0); // the profile ID is a checksum of the old content; zero = not computed
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal profile: header, one tag, identity tables with two entries (what Windows HDR Calibration writes).
    fn profile() -> Vec<u8> {
        let mut b = vec![0u8; 144 + 132];
        put(&mut b, 128, 1);
        b[132..136].copy_from_slice(b"MHC2");
        put(&mut b, 136, 144);
        put(&mut b, 140, 132);
        let t = 144;
        b[t..t + 4].copy_from_slice(b"MHC2");
        put(&mut b, t + 8, 2);
        put(&mut b, t + 16, 580 << 16);
        put(&mut b, t + 20, 36);
        put(&mut b, t + 36, 0x0001_2345);
        for c in 0..3 {
            put(&mut b, t + 24 + 4 * c, (84 + 16 * c) as u32);
            put(&mut b, t + 84 + 16 * c + 12, 1 << 16);
        }
        b
    }

    fn nits(profile: &[u8], input: f64) -> f64 {
        let tag = u32_at(profile, mhc2_entry(profile).unwrap() + 4).unwrap() as usize;
        10000.0 * pq_inverse(sample(&lut(profile, tag, 1).unwrap(), pq(input / 10000.0)))
    }

    #[test]
    fn light_is_scaled_and_the_rest_is_kept() {
        let out = dim(&profile(), 0.25).unwrap();
        for input in [10.0, 100.0, 500.0, 1000.0] {
            assert!((nits(&out, input) / (input * 0.25) - 1.0).abs() < 0.01, "{input}");
        }
        let tag = u32_at(&out, 136).unwrap() as usize;
        assert_eq!(u32_at(&out, tag + 16), Some(580 << 16)); // peak luminance
        assert_eq!(u32_at(&out, tag + MATRIX_AT), Some(0x0001_2345)); // calibration matrix
        assert_eq!(u32_at(&out, tag + LUTS_AT + 8), Some(0)); // black
        assert_eq!(u32_at(&out, 0), Some(out.len() as u32));
    }

    #[test]
    fn damaged_profiles_are_refused_without_panicking() {
        let good = profile();
        assert!(dim(&[], 0.5).is_none());
        for len in 0..good.len() {
            assert!(dim(&good[..len], 0.5).is_none(), "{len}");
        }
        for at in (128..good.len()).step_by(4) {
            for v in [0, 1, 0x7FFF_FFFF, 0xFFFF_FFFF] {
                let mut b = good.clone();
                put(&mut b, at, v);
                let _ = dim(&b, 0.5);
            }
        }
    }
}
