const MAX_TAG_DEPTH: usize = 6;
const MAX_INPUT_CHARS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HexRgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    pub text: String,
    pub color: HexRgb,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Debug, Clone, Copy)]
struct StyledCell {
    ch: char,
    color: HexRgb,
    bold: bool,
    italic: bool,
}

#[derive(Debug, Clone)]
enum Effect {
    Gradient {
        stops: Vec<HexRgb>,
        speed: u64,
    },
    Rainbow {
        speed: u64,
    },
}

#[inline]
fn hex_digit_val(ch: char) -> Option<u8> {
    match ch {
        '0'..='9' => Some(ch as u8 - b'0'),
        'a'..='f' => Some(ch as u8 - b'a' + 10),
        'A'..='F' => Some(ch as u8 - b'A' + 10),
        _ => None,
    }
}

fn parse_hex6_chars(chars: &[char]) -> Option<HexRgb> {
    if chars.len() != 6 {
        return None;
    }
    let r = (hex_digit_val(chars[0])? << 4) | hex_digit_val(chars[1])?;
    let g = (hex_digit_val(chars[2])? << 4) | hex_digit_val(chars[3])?;
    let b = (hex_digit_val(chars[4])? << 4) | hex_digit_val(chars[5])?;
    Some(HexRgb { r, g, b })
}

#[allow(dead_code)]
pub fn parse_hex_rgb(raw: &str, fallback: HexRgb) -> HexRgb {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let b = hex.as_bytes();
    if b.len() != 6 || !b.iter().all(|c| c.is_ascii_hexdigit()) {
        return fallback;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(fallback.r);
    let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(fallback.g);
    let bl = u8::from_str_radix(&hex[4..6], 16).unwrap_or(fallback.b);
    HexRgb { r, g, b: bl }
}

pub fn legacy_char_to_rgb(ch: char) -> Option<HexRgb> {
    let (r, g, b) = match ch.to_ascii_lowercase() {
        '0' => (0x00, 0x00, 0x00),
        '1' => (0x00, 0x00, 0xAA),
        '2' => (0x00, 0xAA, 0x00),
        '3' => (0x00, 0xAA, 0xAA),
        '4' => (0xAA, 0x00, 0x00),
        '5' => (0xAA, 0x00, 0xAA),
        '6' => (0xFF, 0xAA, 0x00),
        '7' => (0xAA, 0xAA, 0xAA),
        '8' => (0x55, 0x55, 0x55),
        '9' => (0x55, 0x55, 0xFF),
        'a' => (0x55, 0xFF, 0x55),
        'b' => (0x55, 0xFF, 0xFF),
        'c' => (0xFF, 0x55, 0x55),
        'd' => (0xFF, 0x55, 0xFF),
        'e' => (0xFF, 0xFF, 0x55),
        'f' => (0xFF, 0xFF, 0xFF),
        _ => return None,
    };
    Some(HexRgb { r, g, b })
}

pub fn nearest_legacy_code(rgb: HexRgb) -> char {
    const TABLE: [(char, HexRgb); 16] = [
        ('0', HexRgb { r: 0x00, g: 0x00, b: 0x00 }),
        ('1', HexRgb { r: 0x00, g: 0x00, b: 0xAA }),
        ('2', HexRgb { r: 0x00, g: 0xAA, b: 0x00 }),
        ('3', HexRgb { r: 0x00, g: 0xAA, b: 0xAA }),
        ('4', HexRgb { r: 0xAA, g: 0x00, b: 0x00 }),
        ('5', HexRgb { r: 0xAA, g: 0x00, b: 0xAA }),
        ('6', HexRgb { r: 0xFF, g: 0xAA, b: 0x00 }),
        ('7', HexRgb { r: 0xAA, g: 0xAA, b: 0xAA }),
        ('8', HexRgb { r: 0x55, g: 0x55, b: 0x55 }),
        ('9', HexRgb { r: 0x55, g: 0x55, b: 0xFF }),
        ('a', HexRgb { r: 0x55, g: 0xFF, b: 0x55 }),
        ('b', HexRgb { r: 0x55, g: 0xFF, b: 0xFF }),
        ('c', HexRgb { r: 0xFF, g: 0x55, b: 0x55 }),
        ('d', HexRgb { r: 0xFF, g: 0x55, b: 0xFF }),
        ('e', HexRgb { r: 0xFF, g: 0xFF, b: 0x55 }),
        ('f', HexRgb { r: 0xFF, g: 0xFF, b: 0xFF }),
    ];
    let mut best = ('f', i32::MAX);
    for (code, cand) in TABLE {
        let dr = rgb.r as i32 - cand.r as i32;
        let dg = rgb.g as i32 - cand.g as i32;
        let db = rgb.b as i32 - cand.b as i32;
        let dist = dr * dr + dg * dg + db * db;
        if dist < best.1 {
            best = (code, dist);
        }
    }
    best.0
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let v = (a as f32) + ((b as f32) - (a as f32)) * t.clamp(0.0, 1.0);
    v.round().clamp(0.0, 255.0) as u8
}

fn sample_gradient(stops: &[HexRgb], t: f32) -> HexRgb {
    if stops.is_empty() {
        return HexRgb { r: 255, g: 255, b: 255 };
    }
    if stops.len() == 1 {
        return stops[0];
    }
    let pos = t.clamp(0.0, 1.0) * ((stops.len() - 1) as f32);
    let idx = (pos.floor() as usize).min(stops.len() - 2);
    let frac = pos - (idx as f32);
    let a = stops[idx];
    let b = stops[idx + 1];
    HexRgb {
        r: lerp_u8(a.r, b.r, frac),
        g: lerp_u8(a.g, b.g, frac),
        b: lerp_u8(a.b, b.b, frac),
    }
}

fn hsv_to_rgb(hue_deg: f32) -> HexRgb {
    let h = hue_deg.rem_euclid(360.0) / 60.0;
    let x = 1.0 - ((h.rem_euclid(2.0)) - 1.0).abs();
    let (r, g, b) = match h.floor() as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    HexRgb {
        r: (r * 255.0).round() as u8,
        g: (g * 255.0).round() as u8,
        b: (b * 255.0).round() as u8,
    }
}

fn trim_chars(mut slice: &[char]) -> &[char] {
    while let Some(&first) = slice.first() {
        if first.is_whitespace() {
            slice = &slice[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = slice.last() {
        if last.is_whitespace() {
            slice = &slice[..slice.len() - 1];
        } else {
            break;
        }
    }
    slice
}

fn chars_eq_ascii_icase(slice: &[char], lit: &[u8]) -> bool {
    slice.len() == lit.len()
        && slice
            .iter()
            .zip(lit.iter())
            .all(|(&c, &b)| c.is_ascii() && (c as u8).eq_ignore_ascii_case(&b))
}

fn chars_strip_prefix_icase<'a>(slice: &'a [char], prefix: &[u8]) -> Option<&'a [char]> {
    if slice.len() < prefix.len() {
        return None;
    }
    let (head, tail) = slice.split_at(prefix.len());
    if chars_eq_ascii_icase(head, prefix) {
        Some(tail)
    } else {
        None
    }
}

fn next_ws_token(slice: &[char]) -> Option<(&[char], &[char])> {
    let trimmed = trim_chars(slice);
    if trimmed.is_empty() {
        return None;
    }
    let end = trimmed
        .iter()
        .position(|c| c.is_whitespace())
        .unwrap_or(trimmed.len());
    Some((&trimmed[..end], &trimmed[end..]))
}

fn parse_u64_chars(slice: &[char]) -> Option<u64> {
    if slice.is_empty() {
        return None;
    }
    let mut val = 0u64;
    for &ch in slice {
        if !ch.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add((ch as u8 - b'0') as u64)?;
    }
    Some(val)
}

fn parse_gradient_tag(inner: &[char]) -> Option<Effect> {
    let body = chars_strip_prefix_icase(inner, b"gradient:")?;
    let (stops_part, mut rest) = next_ws_token(body)?;
    let mut stops = Vec::with_capacity(4);
    let mut speed = 0u64;

    for tok in stops_part.split(|&c| c == ':') {
        let t = trim_chars(tok);
        let hex = t.strip_prefix(&['#']).unwrap_or(t);
        if let Some(rgb) = parse_hex6_chars(hex) {
            if stops.len() < 16 {
                stops.push(rgb);
            }
        } else if chars_eq_ascii_icase(t, b"anim") {
            speed = 1;
        } else {
            return None;
        }
    }
    while let Some((attr, next)) = next_ws_token(rest) {
        rest = next;
        if let Some(val) = chars_strip_prefix_icase(attr, b"speed=") {
            if let Some(n) = parse_u64_chars(val) {
                speed = n.clamp(0, 10);
            }
        } else if chars_eq_ascii_icase(attr, b"anim") {
            speed = speed.max(1);
        }
    }
    if stops.len() < 2 {
        return None;
    }
    Some(Effect::Gradient { stops, speed })
}

fn parse_rainbow_tag(inner: &[char]) -> Option<Effect> {
    let (name, mut rest) = next_ws_token(inner)?;
    if !chars_eq_ascii_icase(name, b"rainbow") {
        return None;
    }
    let mut speed = 0u64;
    while let Some((attr, next)) = next_ws_token(rest) {
        rest = next;
        if let Some(val) = chars_strip_prefix_icase(attr, b"speed=") {
            if let Some(n) = parse_u64_chars(val) {
                speed = n.clamp(0, 10);
            }
        } else if chars_eq_ascii_icase(attr, b"anim") {
            speed = speed.max(1);
        }
    }
    Some(Effect::Rainbow { speed })
}

fn parse_scroll_tag(inner: &[char]) -> Option<(usize, u64, usize)> {
    let (name, mut rest) = next_ws_token(inner)?;
    if !chars_eq_ascii_icase(name, b"scroll") && !chars_eq_ascii_icase(name, b"marquee") {
        return None;
    }
    let mut width = 18usize;
    let mut speed = 1u64;
    let mut gap = 3usize;
    while let Some((attr, next)) = next_ws_token(rest) {
        rest = next;
        if let Some(v) = chars_strip_prefix_icase(attr, b"width=") {
            if let Some(n) = parse_u64_chars(v) {
                width = (n as usize).clamp(4, 64);
            }
        } else if let Some(v) = chars_strip_prefix_icase(attr, b"speed=") {
            if let Some(n) = parse_u64_chars(v) {
                speed = n.clamp(1, 10);
            }
        } else if let Some(v) = chars_strip_prefix_icase(attr, b"gap=") {
            if let Some(n) = parse_u64_chars(v) {
                gap = (n as usize).clamp(1, 12);
            }
        }
    }
    Some((width, speed, gap))
}

fn find_tag_end(chars: &[char], open_idx: usize) -> Option<usize> {
    let limit = (open_idx + 128).min(chars.len());
    (open_idx + 1..limit).find(|&idx| chars[idx] == '>')
}

#[derive(Clone, Copy)]
enum TagKind {
    Scroll,
    Gradient,
    Rainbow,
}

fn is_matching_open(trimmed: &[char], kind: TagKind) -> bool {
    match kind {
        TagKind::Scroll => parse_scroll_tag(trimmed).is_some(),
        TagKind::Gradient => parse_gradient_tag(trimmed).is_some(),
        TagKind::Rainbow => parse_rainbow_tag(trimmed).is_some(),
    }
}

fn is_matching_close(trimmed: &[char], kind: TagKind) -> bool {
    match kind {
        TagKind::Scroll => {
            chars_eq_ascii_icase(trimmed, b"/scroll")
                || chars_eq_ascii_icase(trimmed, b"/marquee")
        }
        TagKind::Gradient => chars_eq_ascii_icase(trimmed, b"/gradient"),
        TagKind::Rainbow => chars_eq_ascii_icase(trimmed, b"/rainbow"),
    }
}

fn find_matching_close(chars: &[char], start_idx: usize, kind: TagKind) -> (usize, usize) {
    let mut depth = 1usize;
    let mut i = start_idx;
    while i < chars.len() {
        if chars[i] == '<'
            && let Some(end) = find_tag_end(chars, i)
        {
            let trimmed = trim_chars(&chars[i + 1..end]);
            if is_matching_close(trimmed, kind) {
                depth -= 1;
                if depth == 0 {
                    return (i, end + 1);
                }
                i = end + 1;
                continue;
            }
            if is_matching_open(trimmed, kind) {
                depth = depth.saturating_add(1);
                i = end + 1;
                continue;
            }
            i = end + 1;
            continue;
        }
        i += 1;
    }
    (chars.len(), chars.len())
}

fn apply_effect_to_cells(cells: &mut [StyledCell], effect: &Effect, frame: u64) {
    let visible_count = cells.iter().filter(|c| !c.ch.is_whitespace()).count();
    if visible_count == 0 {
        return;
    }
    let denom = visible_count.saturating_sub(1).max(1) as f32;
    let mut pos = 0usize;
    match effect {
        Effect::Gradient { stops, speed } => {
            // 0.08 = 2/25, so modulo 25 preserves exact periodicity for large frames.
            let phase = if *speed == 0 {
                0.0
            } else {
                ((frame.saturating_mul(*speed) % 25) as f32) * 0.08
            };
            for cell in cells.iter_mut() {
                if cell.ch.is_whitespace() {
                    continue;
                }
                let raw_t = (pos as f32) / denom;
                let t = if *speed == 0 {
                    raw_t
                } else {
                    let shifted = (raw_t + phase).rem_euclid(2.0);
                    if shifted <= 1.0 { shifted } else { 2.0 - shifted }
                };
                cell.color = sample_gradient(stops, t);
                pos += 1;
            }
        }
        Effect::Rainbow { speed } => {
            // 18.0 = 360/20, so modulo 20 preserves exact periodicity for large frames.
            let shift = if *speed == 0 {
                0.0
            } else {
                ((frame.saturating_mul(*speed) % 20) as f32) * 18.0
            };
            for cell in cells.iter_mut() {
                if cell.ch.is_whitespace() {
                    continue;
                }
                let hue = ((pos as f32) * 32.0 + shift).rem_euclid(360.0);
                cell.color = hsv_to_rgb(hue);
                pos += 1;
            }
        }
    }
}

fn scroll_cells(
    mut cells: Vec<StyledCell>,
    width: usize,
    speed: u64,
    gap: usize,
    frame: u64,
    default_color: HexRgb,
) -> Vec<StyledCell> {
    if cells.len() <= width {
        return cells;
    }
    cells.reserve(gap);
    for _ in 0..gap {
        cells.push(StyledCell {
            ch: ' ',
            color: default_color,
            bold: false,
            italic: false,
        });
    }
    let cycle = cells.len() as u64;
    let offset = (frame.saturating_mul(speed) % cycle) as usize;
    let len = cells.len();
    (0..width)
        .map(|i| cells[(offset + i) % len])
        .collect()
}

fn parse_cells_slice(
    chars: &[char],
    default_color: HexRgb,
    frame: u64,
    animate_scroll: bool,
    state_in: (HexRgb, bool, bool),
    depth: usize,
) -> (Vec<StyledCell>, (HexRgb, bool, bool)) {
    let mut cells: Vec<StyledCell> = Vec::with_capacity(chars.len());
    let (mut color, mut bold, mut italic) = state_in;
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if (ch == '&' || ch == '\u{00A7}') && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '#'
                && i + 7 < chars.len()
                && let Some(rgb) = parse_hex6_chars(&chars[i + 2..i + 8])
            {
                color = rgb;
                bold = false;
                italic = false;
                i += 8;
                continue;
            }
            match next.to_ascii_lowercase() {
                'l' => {
                    bold = true;
                    i += 2;
                    continue;
                }
                'o' => {
                    italic = true;
                    i += 2;
                    continue;
                }
                'r' => {
                    color = default_color;
                    bold = false;
                    italic = false;
                    i += 2;
                    continue;
                }
                c => {
                    if let Some(new_color) = legacy_char_to_rgb(c) {
                        color = new_color;
                        bold = false;
                        italic = false;
                        i += 2;
                        continue;
                    }
                }
            }
        }

        if depth < MAX_TAG_DEPTH
            && ch == '<'
            && let Some(end) = find_tag_end(chars, i)
        {
            let trimmed = trim_chars(&chars[i + 1..end]);

            if let Some((width, speed, gap)) = parse_scroll_tag(trimmed) {
                let (close_start, close_end) =
                    find_matching_close(chars, end + 1, TagKind::Scroll);
                let (inner_cells, _) = parse_cells_slice(
                    &chars[end + 1..close_start],
                    default_color,
                    frame,
                    animate_scroll,
                    (color, bold, italic),
                    depth + 1,
                );
                let emitted = if animate_scroll {
                    scroll_cells(inner_cells, width, speed, gap, frame, default_color)
                } else {
                    inner_cells
                };
                cells.extend(emitted);
                i = close_end;
                continue;
            }

            if let Some(effect) = parse_gradient_tag(trimmed).or_else(|| parse_rainbow_tag(trimmed))
            {
                let kind = match effect {
                    Effect::Gradient { .. } => TagKind::Gradient,
                    Effect::Rainbow { .. } => TagKind::Rainbow,
                };
                let (close_start, close_end) = find_matching_close(chars, end + 1, kind);
                let (mut inner_cells, _) = parse_cells_slice(
                    &chars[end + 1..close_start],
                    default_color,
                    frame,
                    animate_scroll,
                    (color, bold, italic),
                    depth + 1,
                );
                apply_effect_to_cells(&mut inner_cells, &effect, frame);
                cells.extend(inner_cells);
                i = close_end;
                continue;
            }
        }

        cells.push(StyledCell {
            ch,
            color,
            bold,
            italic,
        });
        i += 1;
    }

    (cells, (color, bold, italic))
}

fn coalesce_cells(cells: Vec<StyledCell>) -> Vec<StyledSpan> {
    let mut spans: Vec<StyledSpan> = Vec::new();
    for cell in cells {
        if let Some(last) = spans.last_mut()
            && last.color == cell.color
            && last.bold == cell.bold
            && last.italic == cell.italic
        {
            last.text.push(cell.ch);
            continue;
        }
        let mut text = String::with_capacity(16);
        text.push(cell.ch);
        spans.push(StyledSpan {
            text,
            color: cell.color,
            bold: cell.bold,
            italic: cell.italic,
        });
    }
    spans
}

fn collect_bounded_chars(raw: &str) -> Vec<char> {
    raw.chars().take(MAX_INPUT_CHARS).collect()
}

#[allow(dead_code)]
pub fn parse_styled_spans(raw: &str, default_color: HexRgb) -> Vec<StyledSpan> {
    let chars = collect_bounded_chars(raw);
    let (cells, _) = parse_cells_slice(&chars, default_color, 0, false, (default_color, false, false), 0);
    coalesce_cells(cells)
}

#[allow(dead_code)]
pub fn parse_styled_spans_animated(
    raw: &str,
    default_color: HexRgb,
    frame: u64,
) -> Vec<StyledSpan> {
    let chars = collect_bounded_chars(raw);
    let (cells, _) =
        parse_cells_slice(&chars, default_color, frame, true, (default_color, false, false), 0);
    coalesce_cells(cells)
}

#[allow(dead_code)]
pub fn render_bedrock_legacy_animated(raw: &str, default_color: HexRgb, frame: u64) -> String {
    let spans = parse_styled_spans_animated(raw, default_color, frame);
    let mut out = String::with_capacity(raw.len().min(MAX_INPUT_CHARS) + 16);
    let mut prev: Option<(char, bool, bool)> = None;
    for span in spans {
        let code = nearest_legacy_code(span.color);
        let state = (code, span.bold, span.italic);
        if prev != Some(state) {
            if let Some((_, prev_bold, prev_italic)) = prev
                && ((prev_bold && !span.bold) || (prev_italic && !span.italic))
            {
                out.push_str("\u{00A7}r");
            }
            out.push('\u{00A7}');
            out.push(code);
            if span.bold {
                out.push_str("\u{00A7}l");
            }
            if span.italic {
                out.push_str("\u{00A7}o");
            }
            prev = Some(state);
        }
        out.push_str(&span.text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_legacy_and_coalesce() {
        let base = HexRgb { r: 0xD9, g: 0xD2, b: 0xC5 };
        let spans = parse_styled_spans("&#112233&lHello &rWorld", base);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].color, HexRgb { r: 0x11, g: 0x22, b: 0x33 });
        assert!(spans[0].bold);
        assert_eq!(spans[0].text, "Hello ");
        assert_eq!(spans[1].color, base);
        assert!(!spans[1].bold);
        assert_eq!(spans[1].text, "World");
    }

    #[test]
    fn gradient_interpolates_two_and_three_stops() {
        let base = HexRgb { r: 255, g: 255, b: 255 };
        let spans = parse_styled_spans("<gradient:#FF0000:#0000FF>ABC</gradient>", base);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].color, HexRgb { r: 255, g: 0, b: 0 });
        assert_eq!(spans[1].color, HexRgb { r: 128, g: 0, b: 128 });
        assert_eq!(spans[2].color, HexRgb { r: 0, g: 0, b: 255 });

        let tri = parse_styled_spans("<gradient:#FF0000:#00FF00:#0000FF>ABC</gradient>", base);
        assert_eq!(tri[1].color, HexRgb { r: 0, g: 255, b: 0 });
    }

    #[test]
    fn rainbow_and_animated_gradient_advance_with_frame() {
        let base = HexRgb { r: 255, g: 255, b: 255 };
        let r0 = parse_styled_spans_animated("<rainbow speed=1>ABCD</rainbow>", base, 0);
        let r1 = parse_styled_spans_animated("<rainbow speed=1>ABCD</rainbow>", base, 2);
        assert_ne!(r0[0].color, r0[1].color);
        assert_ne!(r0[0].color, r1[0].color);

        let g0 = parse_styled_spans_animated("<gradient:#FF0000:#0000FF anim>ABC</gradient>", base, 0);
        let g1 = parse_styled_spans_animated("<gradient:#FF0000:#0000FF anim>ABC</gradient>", base, 4);
        assert_ne!(g0[0].color, g1[0].color);
    }

    #[test]
    fn scroll_advances_when_animated_and_unwraps_when_static() {
        let base = HexRgb { r: 255, g: 255, b: 255 };
        let static_spans = parse_styled_spans("<scroll width=5 speed=1>ABCDEFGH</scroll>", base);
        assert_eq!(static_spans[0].text, "ABCDEFGH");

        let f0: String = parse_styled_spans_animated("<scroll width=5 speed=1 gap=2>ABCDEFGH</scroll>", base, 0)
            .into_iter()
            .map(|s| s.text)
            .collect();
        let f1: String = parse_styled_spans_animated("<scroll width=5 speed=1 gap=2>ABCDEFGH</scroll>", base, 1)
            .into_iter()
            .map(|s| s.text)
            .collect();
        assert_eq!(f0, "ABCDE");
        assert_eq!(f1, "BCDEF");
    }

    #[test]
    fn nested_gradient_over_scroll_and_bedrock_coalescing() {
        let base = HexRgb { r: 255, g: 255, b: 255 };
        let spans = parse_styled_spans_animated(
            "<gradient:#FF0000:#0000FF><scroll width=4 speed=1>ABCDEF</scroll></gradient>",
            base,
            1,
        );
        let joined: String = spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, "BCDE");
        assert_eq!(spans[0].color, HexRgb { r: 255, g: 0, b: 0 });
        assert_eq!(spans[spans.len() - 1].color, HexRgb { r: 0, g: 0, b: 255 });

        let bedrock = render_bedrock_legacy_animated("<gradient:#FFFFFF:#FEFEFE>AAAA</gradient>", base, 0);
        assert_eq!(bedrock, "\u{00A7}fAAAA");

        let bad = parse_styled_spans("<gradient:#ZZZ>Hi</gradient>", base);
        assert_eq!(bad[0].text, "<gradient:#ZZZ>Hi</gradient>");
    }

    #[test]
    fn utf8_multibyte_tags_and_deep_unclosed_tags_do_not_panic() {
        let base = HexRgb { r: 0xAA, g: 0xAA, b: 0xAA };
        let utf8 = parse_styled_spans("<ééééé>ok", base);
        assert_eq!(utf8[0].text, "<ééééé>ok");

        let deep = "<rainbow>".repeat(40) + "hi";
        let spans = parse_styled_spans(&deep, base);
        let joined: String = spans.iter().map(|s| s.text.as_str()).collect();
        assert!(joined.ends_with("hi"));
    }

    #[test]
    fn nested_same_type_tags_and_color_reset_after_gradient() {
        let base = HexRgb { r: 0xAA, g: 0xAA, b: 0xAA };
        let spans = parse_styled_spans("<gradient:#FF0000:#0000FF>A</gradient>B", base);
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[1].text, "B");
        assert_eq!(spans[1].color, base);

        let nested = parse_styled_spans("<scroll width=4><scroll width=4>ABCD</scroll>E</scroll>", base);
        let joined: String = nested.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, "ABCDE");

        let invalid_speed = parse_styled_spans_animated("<rainbow Speed=bad>AB</rainbow>", base, 5);
        let speed_zero = parse_styled_spans_animated("<rainbow speed=0>AB</rainbow>", base, 5);
        assert_eq!(invalid_speed[0].color, speed_zero[0].color);

        let bedrock_reset = render_bedrock_legacy_animated("&lA&fB", base, 0);
        assert_eq!(bedrock_reset, "\u{00A7}7\u{00A7}lA\u{00A7}r\u{00A7}fB");
    }
}
