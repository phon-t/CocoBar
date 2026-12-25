#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Note {
    pub id: u64,
    pub text: String,
    pub created_at: u64,
    pub updated_at: u64,
}

impl Note {
    pub(crate) fn title(&self) -> &str {
        self.text
            .lines()
            .find(|line| !line.trim().is_empty())
            .map(str::trim)
            .unwrap_or("Untitled note")
    }

    pub(crate) fn preview(&self) -> String {
        let mut lines = self.text.lines().filter(|line| !line.trim().is_empty());
        lines.next();
        let preview = lines.take(2).map(str::trim).collect::<Vec<_>>().join(" · ");
        if preview.is_empty() {
            "Open this note to read or edit it.".into()
        } else {
            preview
        }
    }
}

// Produce a candidate snapshot. The app only adopts it after a successful disk
// write, so failed saves never advance a card's saved date or lose its old text.
pub(crate) fn edited_notes(
    notes: &[Note],
    active: Option<u64>,
    text: &str,
    now: u64,
) -> (Vec<Note>, Option<u64>) {
    let mut result = notes.to_vec();
    let mut active = active;
    if let Some(note) = active.and_then(|id| result.iter_mut().find(|note| note.id == id)) {
        if note.text != text || note.updated_at == 0 {
            note.text = text.to_string();
            note.updated_at = now;
        }
    } else if !text.trim().is_empty() {
        let id = notes
            .iter()
            .map(|note| note.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        result.push(Note {
            id,
            text: text.to_string(),
            created_at: now,
            updated_at: now,
        });
        active = Some(id);
    }
    result.sort_by_key(|note| std::cmp::Reverse((note.updated_at, note.id)));
    (result, active)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_notes_keep_previous_cards_and_have_unique_ids() {
        let (notes, first) = edited_notes(&[], None, "First\nDetails", 100);
        let (notes, second) = edited_notes(&notes, None, "Second", 100);
        assert_ne!(first, second);
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[1].text, "First\nDetails");
        assert_eq!((notes[0].created_at, notes[0].updated_at), (100, 100));
    }

    #[test]
    fn editing_changes_one_card_and_preserves_creation_date() {
        let (notes, first) = edited_notes(&[], None, "First", 100);
        let (notes, _) = edited_notes(&notes, None, "Second", 110);
        let (edited, _) = edited_notes(&notes, first, "Updated first", 120);
        assert_eq!(edited[0].text, "Updated first");
        assert_eq!((edited[0].created_at, edited[0].updated_at), (100, 120));
        assert_eq!(edited[1], notes[0]);
        assert_eq!(notes[1].text, "First");
        assert_eq!(edited_notes(&edited, first, "Updated first", 130).0, edited);
    }

    #[test]
    fn empty_new_draft_does_not_add_a_card_and_previews_are_readable() {
        assert!(edited_notes(&[], None, " \r\n ", 100).0.is_empty());
        let note = Note {
            id: 1,
            text: "\n Meeting notes\r\n First item\r\nSecond item".into(),
            created_at: 0,
            updated_at: 0,
        };
        assert_eq!(note.title(), "Meeting notes");
        assert_eq!(note.preview(), "First item · Second item");
    }

    #[test]
    fn saving_an_imported_note_records_save_time_without_inventing_creation_time() {
        let imported = Note {
            id: 1,
            text: "Legacy note".into(),
            created_at: 0,
            updated_at: 0,
        };
        let (notes, _) = edited_notes(&[imported], Some(1), "Legacy note", 120);
        assert_eq!((notes[0].created_at, notes[0].updated_at), (0, 120));
    }
}

// ---------------------------------------------------------------------------
// Markdown spans for the note editor.
//
// The editor keeps the raw markdown as the stored text and only paints
// formatting over it, so this parser reports character ranges (in UTF-16
// code units, matching Win32 RichEdit positions) for the content of each
// span and for the marker characters themselves. Markers are hidden in the
// editor unless the caret/selection touches the span's outer range (markers
// included), so each span also reports that outer range. Unclosed
// markers are left alone, and underscores inside words such as
// snake_case_words do not start or end emphasis.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MdKind {
    Bold,
    Italic,
    Code,
    Strike,
    Heading(u8),
    Marker,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MdSpan {
    pub start: usize,
    pub end: usize,
    pub kind: MdKind,
    /// Full range of the enclosing markdown construct, markers included.
    /// For a heading this is the marker plus the heading text; for inline
    /// spans it runs from the opening marker to the closing marker.
    pub outer_start: usize,
    pub outer_end: usize,
}

pub(crate) fn markdown_spans(text: &str) -> Vec<MdSpan> {
    // Work on chars, remembering each char's UTF-16 offset.
    let chars: Vec<char> = text.chars().collect();
    let mut offsets = Vec::with_capacity(chars.len() + 1);
    let mut offset = 0usize;
    for ch in &chars {
        offsets.push(offset);
        offset += ch.len_utf16();
    }
    offsets.push(offset);

    let mut spans = Vec::new();
    let mut line_start = 0usize;
    while line_start <= chars.len() {
        let line_end = chars[line_start..]
            .iter()
            .position(|&c| c == '\n' || c == '\r')
            .map(|p| line_start + p)
            .unwrap_or(chars.len());
        parse_line(&chars, line_start, line_end, &offsets, &mut spans);
        if line_end >= chars.len() {
            break;
        }
        // Skip the line break (\r\n counts as one).
        line_start = line_end + 1;
        if chars[line_end] == '\r' && chars.get(line_start) == Some(&'\n') {
            line_start += 1;
        }
    }
    spans
}

fn push_span(
    spans: &mut Vec<MdSpan>,
    offsets: &[usize],
    start: usize,
    end: usize,
    kind: MdKind,
    outer_start: usize,
    outer_end: usize,
) {
    if start < end {
        spans.push(MdSpan {
            start: offsets[start],
            end: offsets[end],
            kind,
            outer_start: offsets[outer_start],
            outer_end: offsets[outer_end],
        });
    }
}

fn parse_line(
    chars: &[char],
    start: usize,
    end: usize,
    offsets: &[usize],
    spans: &mut Vec<MdSpan>,
) {
    let mut content_start = start;
    // Heading: 1-3 '#' at the start of the line followed by a space.
    let hashes = chars[start..end].iter().take_while(|&&c| c == '#').count();
    if (1..=3).contains(&hashes) && chars.get(start + hashes) == Some(&' ') {
        push_span(
            spans,
            offsets,
            start,
            start + hashes + 1,
            MdKind::Marker,
            start,
            end,
        );
        push_span(
            spans,
            offsets,
            start + hashes + 1,
            end,
            MdKind::Heading(hashes as u8),
            start,
            end,
        );
        content_start = start + hashes + 1;
    }
    parse_inline(chars, content_start, end, offsets, spans);
}

/// Find `marker` in chars[from..end]; returns its char index.
fn find_marker(chars: &[char], from: usize, end: usize, marker: &[char]) -> Option<usize> {
    if marker.is_empty() || end < from + marker.len() {
        return None;
    }
    (from..=end - marker.len()).find(|&i| &chars[i..i + marker.len()] == marker)
}

fn parse_inline(
    chars: &[char],
    start: usize,
    end: usize,
    offsets: &[usize],
    spans: &mut Vec<MdSpan>,
) {
    let mut i = start;
    while i < end {
        // (marker, kind, recurse into content)
        let (marker, kind, recurse): (&[char], MdKind, bool) = if chars[i] == '`' {
            (&['`'], MdKind::Code, false)
        } else if chars[i] == '*' && chars.get(i + 1) == Some(&'*') {
            (&['*', '*'], MdKind::Bold, true)
        } else if chars[i] == '~' && chars.get(i + 1) == Some(&'~') {
            (&['~', '~'], MdKind::Strike, true)
        } else if chars[i] == '*' {
            (&['*'], MdKind::Italic, true)
        } else if chars[i] == '_' {
            (&['_'], MdKind::Italic, true)
        } else {
            i += 1;
            continue;
        };
        let mlen = marker.len();
        // A single '*' that is part of a '**' pair is handled by the bold
        // branch above; an opening marker must be followed by non-space.
        let content_start = i + mlen;
        if content_start >= end || chars[content_start].is_whitespace() {
            i += mlen;
            continue;
        }
        // Find a closing marker whose preceding char is not whitespace.
        // For '_' the closing marker must not be followed by a letter or
        // digit, so snake_case_words stays plain while hii_test_ emphasises
        // "test".
        let mut search = content_start;
        let closing = loop {
            match find_marker(chars, search, end, marker) {
                None => break None,
                Some(j) => {
                    let ok = j > content_start
                        && !chars[j - 1].is_whitespace()
                        && !(marker == ['_']
                            && chars.get(j + 1).is_some_and(|c| c.is_alphanumeric()))
                        && !(marker == ['*']
                            && (chars.get(j + 1) == Some(&'*')
                                || (j > 0 && chars[j - 1] == '*')));
                    if ok {
                        break Some(j);
                    }
                    search = j + 1;
                }
            }
        };
        let Some(close) = closing else {
            i += mlen;
            continue;
        };
        push_span(
            spans,
            offsets,
            i,
            content_start,
            MdKind::Marker,
            i,
            close + mlen,
        );
        push_span(spans, offsets, content_start, close, kind, i, close + mlen);
        push_span(
            spans,
            offsets,
            close,
            close + mlen,
            MdKind::Marker,
            i,
            close + mlen,
        );
        if recurse {
            parse_inline(chars, content_start, close, offsets, spans);
        }
        i = close + mlen;
    }
}

/// Whether a span's markers should be shown for the given selection
/// (UTF-16 offsets, caret when start == end): shown when the selection
/// touches the span's outer range, boundaries included, so clicking into
/// formatted text or arrowing onto its edge reveals the markers for editing.
pub(crate) fn markers_revealed(span: &MdSpan, sel_start: usize, sel_end: usize) -> bool {
    sel_start <= span.outer_end && sel_end >= span.outer_start
}

#[cfg(test)]
mod markdown_tests {
    use super::*;

    fn content(text: &str, kind: MdKind) -> Vec<String> {
        let units: Vec<u16> = text.encode_utf16().collect();
        markdown_spans(text)
            .into_iter()
            .filter(|span| span.kind == kind)
            .map(|span| String::from_utf16_lossy(&units[span.start..span.end]))
            .collect()
    }

    #[test]
    fn bold_italic_code_and_strike() {
        let text = "**hi** helllo hii_test_ and *soft* `code` ~~gone~~";
        assert_eq!(content(text, MdKind::Bold), ["hi"]);
        assert_eq!(content(text, MdKind::Italic), ["test", "soft"]);
        assert_eq!(content(text, MdKind::Code), ["code"]);
        assert_eq!(content(text, MdKind::Strike), ["gone"]);
        assert_eq!(
            content(text, MdKind::Marker),
            ["**", "**", "_", "_", "*", "*", "`", "`", "~~", "~~"]
        );
    }

    #[test]
    fn headings() {
        let text = "# Title\n## Sub\n### Small\n#### Not a heading\n#NoSpace";
        assert_eq!(content(text, MdKind::Heading(1)), ["Title"]);
        assert_eq!(content(text, MdKind::Heading(2)), ["Sub"]);
        assert_eq!(content(text, MdKind::Heading(3)), ["Small"]);
    }

    #[test]
    fn unclosed_and_snake_case_are_left_alone() {
        for text in [
            "**unclosed",
            "*unclosed",
            "`unclosed",
            "~~unclosed",
            "snake_case_words stay plain",
            "a_b_c",
            "2 * 3 * 4",
            "trailing **",
        ] {
            assert!(markdown_spans(text).is_empty(), "{text:?}");
        }
    }

    #[test]
    fn nested_and_adjacent_spans() {
        let text = "**bold *italic* end** and **one****two**";
        assert_eq!(content(text, MdKind::Bold), ["bold *italic* end", "one", "two"]);
        assert_eq!(content(text, MdKind::Italic), ["italic"]);
    }

    #[test]
    fn code_content_is_not_parsed_and_offsets_are_utf16() {
        let text = "🐈 **hi** `**raw**`";
        assert_eq!(content(text, MdKind::Bold), ["hi"]);
        assert_eq!(content(text, MdKind::Code), ["**raw**"]);
        // The cat is two UTF-16 units, so "**" starts at unit 3.
        let first = markdown_spans(text)[0];
        assert_eq!((first.start, first.end, first.kind), (3, 5, MdKind::Marker));
        assert_eq!((first.outer_start, first.outer_end), (3, 9));
    }

    #[test]
    fn multiline_notes_parse_each_line() {
        let text = "# Plan\r\nBuy **milk**\r\n- _later_";
        assert_eq!(content(text, MdKind::Heading(1)), ["Plan"]);
        assert_eq!(content(text, MdKind::Bold), ["milk"]);
        assert_eq!(content(text, MdKind::Italic), ["later"]);
    }
}

#[cfg(test)]
mod marker_reveal_tests {
    use super::*;

    #[test]
    fn markers_hidden_unless_caret_touches_span() {
        // "**hi** helllo hii_test_": bold outer 0..6, italic outer 17..23.
        let spans = markdown_spans("**hi** helllo hii_test_");
        let markers: Vec<&MdSpan> = spans.iter().filter(|s| s.kind == MdKind::Marker).collect();
        assert_eq!(markers.len(), 4);
        // Caret in plain text between the spans: everything hidden.
        assert!(markers.iter().all(|m| !markers_revealed(m, 10, 10)));
        // Caret inside "hi": only the bold markers show.
        assert!(markers_revealed(markers[0], 3, 3));
        assert!(markers_revealed(markers[1], 3, 3));
        assert!(!markers_revealed(markers[2], 3, 3));
        // Caret on the boundaries reveals too (editing the markers).
        assert!(markers_revealed(markers[0], 0, 0));
        assert!(markers_revealed(markers[1], 6, 6));
        assert!(markers_revealed(markers[2], 23, 23));
        // A selection overlapping a span reveals its markers.
        assert!(markers_revealed(markers[2], 15, 18));
        assert!(!markers_revealed(markers[0], 15, 18));
    }

    #[test]
    fn heading_marker_outer_range_covers_the_line() {
        let spans = markdown_spans("# Title\nbody");
        let marker = spans.iter().find(|s| s.kind == MdKind::Marker).unwrap();
        assert_eq!((marker.start, marker.end), (0, 2));
        assert_eq!((marker.outer_start, marker.outer_end), (0, 7));
        assert!(!markers_revealed(marker, 9, 9));
        assert!(markers_revealed(marker, 5, 5));
    }
}

#[cfg(test)]
mod all_formats_hide_tests {
    use super::*;

    #[test]
    fn every_format_marker_hides_and_reveals() {
        // One of each: heading, bold, star-italic, underscore-italic,
        // code, strikethrough. Every marker must belong to an outer range
        // covering its content, hide when the caret is in plain text, and
        // reveal when the caret is inside its own span.
        let text = "# Head\n**bold** *star* _under_ `code` ~~strike~~ plain";
        let spans = markdown_spans(text);
        let markers: Vec<&MdSpan> = spans.iter().filter(|s| s.kind == MdKind::Marker).collect();
        // heading 1 + bold 2 + star 2 + under 2 + code 2 + strike 2
        assert_eq!(markers.len(), 11);
        let plain_caret = text.encode_utf16().count() - 2; // inside "plain"
        for marker in &markers {
            assert!(marker.outer_start <= marker.start && marker.end <= marker.outer_end);
            assert!(
                !markers_revealed(marker, plain_caret, plain_caret),
                "marker at {} should hide",
                marker.start
            );
            let inside = (marker.outer_start + marker.outer_end) / 2;
            assert!(
                markers_revealed(marker, inside, inside),
                "marker at {} should reveal",
                marker.start
            );
        }
        // Each content kind is present exactly once.
        for kind in [
            MdKind::Heading(1),
            MdKind::Bold,
            MdKind::Code,
            MdKind::Strike,
        ] {
            assert_eq!(spans.iter().filter(|s| s.kind == kind).count(), 1, "{kind:?}");
        }
        assert_eq!(
            spans.iter().filter(|s| s.kind == MdKind::Italic).count(),
            2
        );
    }
}
