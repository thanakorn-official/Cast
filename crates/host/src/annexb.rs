//! H.264 Annex B handling.

const NAL_IDR: u8 = 5;
const NAL_SPS: u8 = 7;
const NAL_DELIMITER: u8 = 9;

/// Adds `header` (SPS/PPS) to an IDR access unit that carries no SPS of its own.
/// It goes first, but after an access unit delimiter, which must stay the first NAL unit.
pub fn ensure_parameter_sets(mut au: Vec<u8>, header: &[u8]) -> Vec<u8> {
    let has = |wanted| nal_units(&au).any(|(_, t)| t == wanted);
    if has(NAL_IDR) && !has(NAL_SPS) {
        let delimited = nal_units(&au)
            .next()
            .is_some_and(|(_, t)| t == NAL_DELIMITER);
        let second = nal_units(&au).nth(1).map_or(0, |(start, _)| start);
        let at = if delimited { second } else { 0 };
        au.splice(at..at, header.iter().copied());
    }
    au
}

/// Where the start code of each NAL unit begins, and the unit's type. A 4 byte start
/// code ends in the 3 byte one, so matching `00 00 01` finds both.
fn nal_units(au: &[u8]) -> impl Iterator<Item = (usize, u8)> {
    au.windows(4)
        .enumerate()
        .filter(|(_, w)| w[..3] == [0, 0, 1])
        .map(|(i, w)| {
            let long = i > 0 && au[i - 1] == 0;
            (i - usize::from(long), w[3] & 0x1F)
        })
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
    fn inserts_header_after_an_access_unit_delimiter() {
        // The delimiter must stay the first NAL unit.
        for idr in [vec![0, 0, 1, 0x65, 0x11], vec![0, 0, 0, 1, 0x65, 0x11]] {
            for delimiter in [vec![0, 0, 0, 1, 0x09, 0x10], vec![0, 0, 1, 0x09, 0x10]] {
                let au = [&delimiter[..], &idr].concat();
                let expected = [&delimiter, HEADER, &idr].concat();
                assert_eq!(ensure_parameter_sets(au, HEADER), expected);
            }
        }
    }

    #[test]
    fn finds_idr_after_other_nal_units() {
        let au = vec![0, 0, 0, 1, 0x06, 0x05, 0, 0, 1, 0x65, 0x11];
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
