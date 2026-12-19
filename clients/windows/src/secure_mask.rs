//! Password fields never reach the brain (F27, RT-13): before a frame is
//! encoded, the focused password field and the ones a bounded background
//! scan found are blacked out. When the client cannot tell whether a
//! password field has focus, the frame is held back (`frames_held`) rather
//! than sent unmasked. Pure: the UI Automation reads are in
//! `win::secure_scan`; rects here are `[x, y, w, h]` in global pixels.

use crate::frame::Bgra;

/// What the focused element is.
#[derive(Debug, Clone, PartialEq)]
pub enum FocusProbe {
    /// A password field, at this rect.
    Password([f64; 4]),
    NotPassword,
    /// UI Automation did not answer in time, or failed.
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MaskDecision {
    /// Send the frame with these rects (global pixels, inside the region) black.
    Send { black: Vec<[f64; 4]> },
    /// Hold the frame back; the reason goes into `client.state.frames_held`.
    Hold(String),
}

/// The reason a frame is held while the focus cannot be read.
pub const HELD_UNKNOWN_FOCUS: &str = "cannot tell whether a password field has focus";

/// Decide for one frame of `region`. `scanned` are the password fields the
/// background scan found; `scan_fresh` says whether that scan is recent
/// enough to trust. A focused password field is always blacked out; an
/// unknown focus holds the frame. A stale scan's rects are still blacked
/// out (they may have moved, so they are kept rather than dropped).
pub fn decide(focus: FocusProbe, scanned: &[[f64; 4]], scan_fresh: bool, region: [f64; 4]) -> MaskDecision {
    let mut black: Vec<[f64; 4]> = Vec::new();
    match focus {
        FocusProbe::Unknown => return MaskDecision::Hold(HELD_UNKNOWN_FOCUS.into()),
        FocusProbe::Password(r) => black.extend(clip(r, region)),
        FocusProbe::NotPassword => {}
    }
    let _ = scan_fresh; // fresh or stale, every scanned field is masked
    for r in scanned {
        if let Some(c) = clip(*r, region)
            && !black.contains(&c)
        {
            black.push(c);
        }
    }
    MaskDecision::Send { black }
}

/// `r` clipped to `region`; None when they do not overlap.
pub fn clip(r: [f64; 4], region: [f64; 4]) -> Option<[f64; 4]> {
    if r.iter().any(|v| !v.is_finite()) || r[2] <= 0.0 || r[3] <= 0.0 {
        return None;
    }
    let x1 = r[0].max(region[0]);
    let y1 = r[1].max(region[1]);
    let x2 = (r[0] + r[2]).min(region[0] + region[2]);
    let y2 = (r[1] + r[3]).min(region[1] + region[3]);
    (x2 > x1 && y2 > y1).then_some([x1, y1, x2 - x1, y2 - y1])
}

/// A global rect inside `region` to pixels of an image of `size` that shows
/// the region, rounded outwards (a field is never left half visible).
pub fn to_pixels(r: [f64; 4], region: [f64; 4], size: [u32; 2]) -> Option<[u32; 4]> {
    let r = clip(r, region)?;
    let sx = size[0] as f64 / region[2];
    let sy = size[1] as f64 / region[3];
    let x0 = ((r[0] - region[0]) * sx).floor().max(0.0);
    let y0 = ((r[1] - region[1]) * sy).floor().max(0.0);
    let x1 = ((r[0] + r[2] - region[0]) * sx).ceil().min(size[0] as f64);
    let y1 = ((r[1] + r[3] - region[1]) * sy).ceil().min(size[1] as f64);
    (x1 > x0 && y1 > y0).then_some([x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
}

/// Paint `rects_px` (`[x, y, w, h]` in pixels of `img`) opaque black.
pub fn blackout(img: &mut Bgra, rects_px: &[[u32; 4]]) {
    let (w, h) = (img.width, img.height);
    for r in rects_px {
        let x0 = r[0].min(w);
        let y0 = r[1].min(h);
        let x1 = r[0].saturating_add(r[2]).min(w);
        let y1 = r[1].saturating_add(r[3]).min(h);
        for y in y0..y1 {
            let start = ((y * w + x0) * 4) as usize;
            let end = ((y * w + x1) * 4) as usize;
            for px in img.data[start..end].chunks_exact_mut(4) {
                px.copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    }
}

/// The whole step for one image of `region`: decide, then black out, or
/// return the hold reason.
pub fn apply(
    img: &mut Bgra,
    region: [f64; 4],
    focus: FocusProbe,
    scanned: &[[f64; 4]],
    scan_fresh: bool,
) -> Result<(), String> {
    match decide(focus, scanned, scan_fresh, region) {
        MaskDecision::Hold(why) => Err(why),
        MaskDecision::Send { black } => {
            let size = [img.width, img.height];
            let px: Vec<[u32; 4]> = black.iter().filter_map(|r| to_pixels(*r, region, size)).collect();
            blackout(img, &px);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGION: [f64; 4] = [100.0, 100.0, 400.0, 200.0];

    #[test]
    fn a_focused_password_field_is_black_and_an_unknown_focus_holds() {
        let pw = [150.0, 150.0, 100.0, 20.0];
        assert_eq!(
            decide(FocusProbe::Password(pw), &[], true, REGION),
            MaskDecision::Send { black: vec![pw] }
        );
        assert_eq!(
            decide(FocusProbe::Unknown, &[pw], true, REGION),
            MaskDecision::Hold(HELD_UNKNOWN_FOCUS.into())
        );
        assert_eq!(
            decide(FocusProbe::NotPassword, &[], true, REGION),
            MaskDecision::Send { black: vec![] }
        );
    }

    #[test]
    fn scanned_fields_are_masked_fresh_or_stale_and_clipped_to_the_region() {
        let inside = [120.0, 120.0, 50.0, 10.0];
        let half = [450.0, 280.0, 100.0, 40.0];
        let outside = [0.0, 0.0, 50.0, 50.0];
        let d = decide(FocusProbe::NotPassword, &[inside, half, outside], false, REGION);
        assert_eq!(
            d,
            MaskDecision::Send {
                black: vec![inside, [450.0, 280.0, 50.0, 20.0]]
            }
        );
        // The focused field found by the scan too is listed once.
        let d = decide(FocusProbe::Password(inside), &[inside], true, REGION);
        assert_eq!(d, MaskDecision::Send { black: vec![inside] });
    }

    #[test]
    fn blackout_paints_only_the_rects() {
        let mut img = Bgra {
            width: 4,
            height: 3,
            data: vec![200; 48],
        };
        blackout(&mut img, &[[1, 1, 2, 1], [3, 2, 9, 9]]);
        let black = |x: usize, y: usize| img.data[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4] == [0, 0, 0, 255];
        assert!(black(1, 1) && black(2, 1) && black(3, 2));
        assert!(!black(0, 0) && !black(0, 1) && !black(3, 1) && !black(2, 2));
    }

    #[test]
    fn global_rects_map_to_frame_pixels_outwards() {
        // A 400x200 region shown at 200x100: half scale.
        assert_eq!(
            to_pixels([101.0, 101.0, 3.0, 3.0], REGION, [200, 100]),
            Some([0, 0, 2, 2])
        );
        assert_eq!(to_pixels([0.0, 0.0, 10.0, 10.0], REGION, [200, 100]), None);
        let mut img = Bgra {
            width: 200,
            height: 100,
            data: vec![255; 200 * 100 * 4],
        };
        assert!(apply(&mut img, REGION, FocusProbe::Unknown, &[], true).is_err());
        apply(
            &mut img,
            REGION,
            FocusProbe::Password([100.0, 100.0, 4.0, 4.0]),
            &[],
            true,
        )
        .unwrap();
        assert_eq!(&img.data[0..4], &[0, 0, 0, 255]);
        assert_eq!(&img.data[2 * 4..2 * 4 + 4], &[255, 255, 255, 255]);
    }
}
