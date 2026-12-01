//! The plain side of the PDF views (PDFKit's `PDFView`, WV-0054): what a host asks of
//! them and what they report. The Objective-C side is in `mac.rs`.
//!
//! Coordinates on a page are PDFKit's: points from the page's bottom-left corner, y up.
//! Character indices are of the page's text as Rust `char`s, not PDFKit's UTF-16 units.

/// A link of a page and where it goes ([`PdfViewEvent::Page`]).
#[derive(Debug, Clone, PartialEq)]
pub struct PdfLinkInfo {
    /// x, y, width, height.
    pub rect: [f32; 4],
    pub target: PdfTarget,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PdfTarget {
    Url(String),
    /// A page (from 0) and a height on it.
    Page {
        page: usize,
        y: Option<f32>,
    },
}

/// An entry of a document's outline.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfOutlineEntry {
    pub title: String,
    pub depth: usize,
    pub page: usize,
    pub y: Option<f32>,
}

/// What a PDF view reports ([`crate::Event::Pdf`]).
#[derive(Debug, Clone, PartialEq)]
pub enum PdfViewEvent {
    /// The document is open; one [`PdfViewEvent::Page`] for each page follows, a few at a
    /// time.
    Opened {
        pages: usize,
        outline: Vec<PdfOutlineEntry>,
        title: Option<String>,
    },
    /// The text of a page: its characters, each one's box (x, y, width, height; zero
    /// for a character PDFKit has no box for), the page's size and its links.
    Page {
        index: usize,
        text: String,
        boxes: Vec<[f32; 4]>,
        size: [f32; 2],
        links: Vec<PdfLinkInfo>,
    },
    Failed {
        message: String,
    },
    /// What is in view after the view scrolled or zoomed: the page and height at its top
    /// edge and at its bottom edge, and the zoom in percent.
    Viewport {
        top: (usize, f32),
        bottom: (usize, f32),
        scale: u32,
    },
    /// A click (no drag) on a page, at this point.
    Click {
        page: usize,
        x: f32,
        y: f32,
    },
    /// A click (no drag) with the Command key held, on a page at this point: SyncTeX's
    /// backward search (spec/web/pdf.md#R125).
    CommandClick {
        page: usize,
        x: f32,
        y: f32,
    },
    /// Text was selected with the mouse: its first and last character, each a page and an
    /// index. The view's own selection is taken away; the host shows the selection.
    Selected {
        start: (usize, usize),
        end: (usize, usize),
    },
    /// A link to outside the document was clicked. The view does not follow it.
    Link {
        url: String,
    },
}

// Events are compared in tests; the boxes are never NaN.
impl Eq for PdfViewEvent {}

/// Where a [`crate::WebViews::pdf_show`] scrolls to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PdfReveal {
    Nothing,
    /// As little as makes the cursor seen.
    Cursor,
    /// This height of this page at the top (the page's top for `None`).
    Page {
        page: usize,
        y: Option<f32>,
    },
}

/// Characters of a page, `start..end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfSpan {
    pub page: usize,
    pub start: usize,
    pub end: usize,
}

/// The colours of a PDF view, as `0xRRGGBB`, and whether pages are shown inverted with
/// their hues kept (midnight).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfColours {
    pub midnight: bool,
    pub cursor: u32,
    pub selection: u32,
    pub matched: u32,
    pub background: u32,
}

/// Whether a main frame's response is a PDF for edom's own view rather than WebKit's: its
/// type says so (`application/pdf`, `application/x-pdf`), or a generic binary type comes
/// for a path that ends in `.pdf` (servers that do not know the type).
pub fn is_pdf_response(mime: Option<&str>, url: &str) -> bool {
    let mime = mime
        .map(|mime| {
            mime.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    if matches!(mime.as_str(), "application/pdf" | "application/x-pdf") {
        return true;
    }
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    path.ends_with(".pdf")
        && matches!(
            mime.as_str(),
            "" | "application/octet-stream" | "binary/octet-stream" | "application/download"
        )
}

/// What a view does with a navigation's response: show it (WebKit's own viewer for a
/// PDF, in WebKit's sandboxed processes) or download it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseChoice {
    Show,
    Download,
}

/// What a view does with a response: a main frame's response WebKit cannot show, or one
/// sent as an attachment, is downloaded, and so is a PDF while the view captures PDFs
/// (`web-save-next-pdf`, helia). A PDF the main frame goes to is shown by WebKit, whoever
/// started the navigation: edom's own view parses PDFs in edom's process and so has one
/// only when the owner asks for it (`web-pdf-open`, spec/web/browser-security.md#R22).
pub fn response_choice(
    main_frame: bool,
    can_show: bool,
    attachment: bool,
    pdf: bool,
    capturing: bool,
) -> ResponseChoice {
    // Only the main frame's PDF is captured: an ad frame's PDF does not end in the
    // owner's notes (spec/web/browser-security.md#R97).
    if main_frame && ((pdf && capturing) || !can_show || attachment) {
        ResponseChoice::Download
    } else {
        ResponseChoice::Show
    }
}

/// Whether `mime` is a PDF's type, either of them: a capture ends at its first PDF of
/// either (R97).
pub fn is_pdf_type(mime: &str) -> bool {
    mime.eq_ignore_ascii_case("application/pdf") || mime.eq_ignore_ascii_case("application/x-pdf")
}

/// The UTF-16 offset of each character of `text`, and one past the last: what PDFKit's
/// indices are.
pub fn utf16_offsets(text: &str) -> Vec<u32> {
    let mut offsets = Vec::with_capacity(text.len() + 1);
    let mut at = 0u32;
    for c in text.chars() {
        offsets.push(at);
        at += c.len_utf16() as u32;
    }
    offsets.push(at);
    offsets
}

/// Whether `c` breaks a line of a page's text: such a character is given no box, and the
/// core's text model (`core/src/pdf/text.rs`) ends a line at the same characters.
pub fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}' | '\u{c}')
}

/// Whether `c` is a format character that changes how the text around it is shown
/// without being seen itself (bidirectional controls such as U+202E, zero widths, the
/// byte order mark, tags): left out of file names (SEC-0087). The core's downloads
/// (`core/src/web/download.rs`) keep the same list.
pub fn hides_text(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{070F}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206F}'
        | '\u{FEFF}'
        | '\u{FFF9}'..='\u{FFFB}'
        | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

/// A file name for a downloaded PDF from what the server suggested: no path, no leading
/// dot, no format characters, at most 100 characters, ending in `.pdf`.
pub fn download_name(suggested: &str) -> String {
    let base: String = suggested
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control() && *c != ':' && !hides_text(*c))
        .take(100)
        .collect();
    // Leading dots and spaces go, as for downloads (SEC-0101): no hidden file.
    let base = base
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim();
    let base = if base.is_empty() { "document" } else { base };
    if base.to_ascii_lowercase().ends_with(".pdf") {
        base.to_owned()
    } else {
        format!("{base}.pdf")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // spec: web/browser-security#R22
    #[test]
    fn a_pages_pdf_is_shown_by_webkit_unless_captured() {
        use ResponseChoice::{Download, Show};
        // A PDF a page's main frame goes to: WebKit's viewer, in its sandbox.
        assert_eq!(response_choice(true, true, false, true, false), Show);
        // Asked for by the owner (web-save-next-pdf, helia): downloaded.
        assert_eq!(response_choice(true, true, false, true, true), Download);
        // An attachment, or a type WebKit cannot show: a download.
        assert_eq!(response_choice(true, true, true, true, false), Download);
        assert_eq!(response_choice(true, false, false, false, false), Download);
        // A frame's response is shown or refused by WebKit.
        assert_eq!(response_choice(false, false, true, false, false), Show);
    }

    /// A capture takes only the main frame's PDF: a frame's PDF while `helia-fetch-pdf`
    /// waits is shown by WebKit, not downloaded (spec/web/browser-security.md#R97).
    // spec: web/browser-security#R97
    #[test]
    fn a_capture_takes_only_the_main_frames_pdf() {
        assert_eq!(
            response_choice(false, true, false, true, true),
            ResponseChoice::Show,
            "a frame's PDF was captured"
        );
        assert!(is_pdf_type("application/x-pdf") && is_pdf_type("Application/PDF"));
        assert!(!is_pdf_type("text/html"));
    }

    // spec: web/pdf#R69
    #[test]
    fn format_characters_are_left_out_of_names() {
        assert_eq!(download_name("report\u{202E}fdp.exe"), "reportfdp.exe.pdf");
        assert!(hides_text('\u{202E}') && hides_text('\u{200B}') && !hides_text('a'));
    }

    // spec: web/pdf#R67
    #[test]
    fn pdf_responses_are_known_by_type_or_by_path() {
        assert!(is_pdf_response(
            Some("application/pdf"),
            "https://a.example/x"
        ));
        assert!(is_pdf_response(
            Some("Application/PDF; charset=binary"),
            "https://a.example/x"
        ));
        assert!(is_pdf_response(
            Some("application/octet-stream"),
            "https://a.example/p.PDF?x=1"
        ));
        assert!(!is_pdf_response(
            Some("text/html"),
            "https://a.example/p.pdf"
        ));
        assert!(!is_pdf_response(
            Some("application/octet-stream"),
            "https://a.example/p.zip"
        ));
        assert!(!is_pdf_response(None, "https://a.example/pdf"));
    }

    // spec: web/pdf#R10, web/pdf#R73
    #[test]
    fn line_breaks_are_the_cores() {
        for c in ['\n', '\r', '\u{2028}', '\u{2029}', '\u{c}'] {
            assert!(is_line_break(c), "{c:?}");
        }
        assert!(!is_line_break(' ') && !is_line_break('\t') && !is_line_break('a'));
    }

    // spec: web/pdf#R57
    #[test]
    fn offsets_count_utf16_units() {
        assert_eq!(utf16_offsets("a\u{1d400}b"), vec![0, 1, 3, 4]);
    }

    // spec: web/pdf#R69
    #[test]
    fn download_names_are_plain() {
        assert_eq!(download_name("../../etc/passwd"), "passwd.pdf");
        assert_eq!(download_name(".hidden.pdf"), "hidden.pdf");
        assert_eq!(download_name(""), "document.pdf");
        assert_eq!(download_name("paper.PDF"), "paper.PDF");
        assert_eq!(download_name(" .profile"), "profile.pdf");
        assert_eq!(download_name(". . .x"), "x.pdf");
    }
}
