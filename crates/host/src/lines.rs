//! Where a line of text ends. Thai puts no spaces between its words, and egui would break it in the middle of one.
//! Windows has a dictionary.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use eframe::egui::{self, Color32, FontId, Galley};
use windows::Win32::Globalization::{UBRK_LINE, ubrk_close, ubrk_next, ubrk_open};
use windows::core::s;

/// What `ubrk_next` returns after the last place.
const NO_MORE: i32 = -1;

/// After how many characters of `text` a line may end, from the first place on.
fn find_ends(text: &str) -> Vec<usize> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut places = Vec::new();
    // SAFETY: the text stays where it is until the last call.
    unsafe {
        let mut status = Default::default();
        let length = units.len() as i32;
        let found = ubrk_open(UBRK_LINE, s!("th"), units.as_ptr(), length, &mut status);
        if found.is_null() {
            return places;
        }
        loop {
            match ubrk_next(found) {
                NO_MORE => break,
                place => places.push(place as usize),
            }
        }
        ubrk_close(found);
    }
    // Windows counts in units, of which some characters have two.
    let mut units = 0;
    let ends = text.chars().map(|c| {
        units += c.len_utf16();
        units
    });
    (1..)
        .zip(ends)
        .filter(|(_, units)| places.binary_search(units).is_ok())
        .map(|(count, _)| count)
        .collect()
}

/// The same for a text that was asked for before: a window says the same things in every frame.
fn ends(text: &str) -> Arc<[usize]> {
    static KNOWN: LazyLock<Mutex<HashMap<String, Arc<[usize]>>>> = LazyLock::new(Mutex::default);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(ends) = known.get(text) {
        return ends.clone();
    }
    if known.len() > 500 {
        known.clear();
    }
    let ends: Arc<[usize]> = find_ends(text).into();
    known.insert(text.into(), ends.clone());
    ends
}

/// `text` with a line break wherever it has to go on in the next line. `edges` are the left and the right one of each
/// character while all of it is one line, and `ends` is where a line may end.
fn wrap(text: &str, edges: &[(f32, f32)], ends: &[usize], width: f32) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() != edges.len() {
        return text.into();
    }
    // What is there to be seen of these characters, without the spaces at the end.
    let seen = |from: usize, to: usize| {
        let last = (from..to).rev().find(|&i| !chars[i].is_whitespace());
        last.map_or(from, |last| last + 1)
    };
    let mut lines = String::new();
    let (mut from, mut last) = (0, 0);
    for &end in ends.iter().chain([&chars.len()]) {
        let to = seen(from, end);
        let is_too_long = to > from && edges[to - 1].1 - edges[from].0 > width;
        if is_too_long && last > from {
            lines.extend(&chars[from..seen(from, last)]);
            lines.push('\n');
            from = last;
        }
        last = end;
    }
    lines.extend(&chars[from..]);
    lines
}

/// `text` in lines of at most `width`. Its colour is given when it is painted.
pub fn laid(ui: &egui::Ui, text: &str, font: FontId, width: f32) -> Arc<Galley> {
    let painter = ui.painter();
    let line = |text: &str| painter.layout_no_wrap(text.into(), font.clone(), Color32::PLACEHOLDER);
    let whole = line(text);
    if whole.size().x <= width {
        return whole;
    }
    let lines: Vec<String> = (text.split('\n'))
        .map(|text| {
            let whole = line(text);
            let glyphs = whole.rows.iter().flat_map(|row| &row.glyphs);
            let edges: Vec<_> = glyphs.map(|glyph| (glyph.pos.x, glyph.max_x())).collect();
            wrap(text, &edges, &ends(text), width)
        })
        .collect();
    // A word that is wider than all there is still has to be broken, and a line that just fits has not.
    painter.layout(lines.join("\n"), font, Color32::PLACEHOLDER, width + 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character as wide as the next.
    fn even(text: &str) -> Vec<(f32, f32)> {
        let count = text.chars().count();
        (0..count).map(|i| (i as f32, i as f32 + 1.0)).collect()
    }

    fn wrapped(text: &str, width: f32) -> Vec<String> {
        let lines = wrap(text, &even(text), &find_ends(text), width);
        lines.lines().map(String::from).collect()
    }

    #[test]
    fn thai_is_broken_between_its_words() {
        let text = "ปลดล็อกเครื่องนั้นแล้วกดอนุญาตบนหน้าจอ";
        let ends = find_ends(text);
        let chars: Vec<char> = text.chars().collect();
        let mut from = 0;
        let mut words = Vec::new();
        for end in ends {
            words.push(chars[from..end].iter().collect::<String>());
            from = end;
        }
        assert!(words.contains(&"เครื่อง".into()), "{words:?}");
        assert!(words.contains(&"อนุญาต".into()), "{words:?}");
        for line in wrapped(text, 14.0) {
            assert!(line.chars().count() <= 14, "{line}");
        }
        assert_eq!(wrapped(text, 14.0).concat(), text);
    }

    #[test]
    fn a_line_keeps_no_space_at_its_end() {
        let lines = wrapped("Plug the cable in again", 9.0);
        assert_eq!(lines, ["Plug the", "cable in", "again"]);
        // What is too long for any line is left to egui.
        assert_eq!(
            wrapped("A Donaudampfschiff goes", 6.0)[1],
            "Donaudampfschiff"
        );
    }

    #[test]
    fn counts_characters_and_not_what_windows_counts() {
        // The first one has two units.
        assert_eq!(find_ends("🗿 moai"), [2, 6]);
        assert_eq!(find_ends(""), [0; 0]);
    }
}
