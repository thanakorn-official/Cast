//! Where the captured image goes inside the encoded frame.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Fits `src` centered inside `dst`, keeping its aspect ratio. All values are even.
pub fn letterbox(src: (u32, u32), dst: (u32, u32)) -> Rect {
    let [sw, sh, dw, dh] = [src.0, src.1, dst.0, dst.1].map(u64::from);
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return Rect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
    }
    let (w, h) = if sw * dh >= sh * dw {
        (dw, sh * dw / sw)
    } else {
        (sw * dh / sh, dh)
    };
    // A very thin source would round to nothing, so keep at least one even step.
    let (w, h) = (even(w.max(2) as u32), even(h.max(2) as u32));
    Rect {
        x: even((dst.0.saturating_sub(w)) / 2),
        y: even((dst.1.saturating_sub(h)) / 2),
        w,
        h,
    }
}

/// The device size rounded down to even, as H.264 4:2:0 requires.
pub fn encode_size(device: (u32, u32)) -> (u32, u32) {
    (even(device.0), even(device.1))
}

fn even(v: u32) -> u32 {
    v & !1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u32, y: u32, w: u32, h: u32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn pillarboxes_on_a_wider_screen() {
        assert_eq!(
            letterbox((1920, 1080), (1600, 720)),
            rect(160, 0, 1280, 720)
        );
    }

    #[test]
    fn letterboxes_on_a_taller_screen() {
        assert_eq!(letterbox((1920, 1080), (1280, 800)), rect(0, 40, 1280, 720));
    }

    #[test]
    fn rounds_to_even_on_a_portrait_screen() {
        let r = letterbox((1920, 1080), (720, 1600));
        assert_eq!((r.w, r.h), (720, 404));
        assert!([r.x, r.y, r.w, r.h].iter().all(|v| v % 2 == 0));
        assert!(r.x + r.w <= 720 && r.y + r.h <= 1600);
    }

    #[test]
    fn stays_even_inside_odd_and_extreme_sizes() {
        let sizes = [2, 3, 5, 101, 720, 1081, 10_000, u32::MAX];
        for &sw in &sizes {
            for &sh in &sizes {
                for &dw in &sizes {
                    for &dh in &sizes {
                        let r = letterbox((sw, sh), (dw, dh));
                        let case = format!("{sw}x{sh} in {dw}x{dh}: {r:?}");
                        assert!([r.x, r.y, r.w, r.h].iter().all(|v| v % 2 == 0), "{case}");
                        assert!(r.w >= 2 && r.h >= 2, "{case}");
                        assert!(u64::from(r.x) + u64::from(r.w) <= u64::from(dw), "{case}");
                        assert!(u64::from(r.y) + u64::from(r.h) <= u64::from(dh), "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn zero_input_gives_an_empty_rect() {
        assert_eq!(letterbox((0, 1080), (1280, 720)), rect(0, 0, 0, 0));
        assert_eq!(letterbox((1920, 1080), (0, 720)), rect(0, 0, 0, 0));
    }

    #[test]
    fn encode_size_rounds_down_to_even() {
        assert_eq!(encode_size((1081, 2401)), (1080, 2400));
        assert_eq!(encode_size((720, 1600)), (720, 1600));
    }
}
