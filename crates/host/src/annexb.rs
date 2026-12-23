//! H.264 Annex B handling.

const NAL_IDR: u8 = 5;
const NAL_SPS: u8 = 7;

/// Prepends `header` (SPS/PPS) to an IDR access unit that carries no SPS of its own.
pub fn ensure_parameter_sets(au: Vec<u8>, header: &[u8]) -> Vec<u8> {
    let has = |wanted| nal_types(&au).any(|t| t == wanted);
    if has(NAL_IDR) && !has(NAL_SPS) {
        [header, &au].concat()
    } else {
        au
    }
}

/// The type of each NAL unit. A 4 byte start code ends in the 3 byte one, so
/// matching `00 00 01` finds both.
fn nal_types(au: &[u8]) -> impl Iterator<Item = u8> {
    au.windows(4)
        .filter(|w| w[..3] == [0, 0, 1])
        .map(|w| w[3] & 0x1F)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &[u8] = &[0, 0, 0, 1, 0x67, 0xAA, 0, 0, 0, 1, 0x68, 0xBB];

    #[test]
    fn prepends_header_to_idr_without_sps() {
        for au in [vec![0, 0, 1, 0x65, 0x11], vec![0, 0, 0, 1, 0x65, 0x11]] {
            let expected = [HEADER, &au].concat();
            assert_eq!(ensure_parameter_sets(au, HEADER), expected);
        }
    }

    #[test]
    fn finds_idr_after_other_nal_units() {
        let au = vec![0, 0, 0, 1, 0x09, 0xF0, 0, 0, 1, 0x65, 0x11];
        let expected = [HEADER, &au].concat();
        assert_eq!(ensure_parameter_sets(au, HEADER), expected);
    }

    #[test]
    fn leaves_idr_with_sps_alone() {
        let three = vec![0, 0, 1, 0x67, 0xAA, 0, 0, 1, 0x65, 0x11];
        let four = vec![0, 0, 0, 1, 0x67, 0xAA, 0, 0, 0, 1, 0x65, 0x11];
        for au in [three, four] {
            assert_eq!(ensure_parameter_sets(au.clone(), HEADER), au);
        }
    }

    #[test]
    fn leaves_non_idr_alone() {
        // 0x65 in the payload is not a NAL header without a start code.
        for au in [
            vec![0, 0, 1, 0x41, 0x65],
            vec![0, 0, 0, 1, 0x41, 0x65],
            vec![0, 0, 1],
            vec![],
        ] {
            assert_eq!(ensure_parameter_sets(au.clone(), HEADER), au);
        }
    }
}
