//! What kind of file a document is, and the text it contains.
//!
//! Text is taken from the file itself, without a model: a PDF produced by a
//! bank or a vendor carries its text, and that text is what anything a model
//! later reads out of the document can be checked against.

use crate::{CoreError, CoreResult};

/// The largest file kept as a document.
pub const MAX_DOCUMENT_BYTES: usize = 25 * 1024 * 1024;
/// Text beyond this is cut; no statement or invoice comes near it.
const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;

/// The media type, from the file's content and not its name.
pub fn media_type(bytes: &[u8]) -> CoreResult<&'static str> {
    if bytes.is_empty() {
        return Err(CoreError::Invalid("the file is empty".into()));
    }
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(CoreError::Invalid(format!("the file is larger than {} MB", MAX_DOCUMENT_BYTES / 1024 / 1024)));
    }
    if bytes.starts_with(b"%PDF-") {
        Ok("application/pdf")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Ok("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Ok("image/jpeg")
    } else if bytes.starts_with(b"GIF8") {
        Ok("image/gif")
    } else if bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Ok("image/webp")
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        Ok("image/tiff")
    } else if bytes.len() > 12 && &bytes[4..8] == b"ftyp" && [&b"heic"[..], b"heix", b"mif1", b"heif"].contains(&&bytes[8..12]) {
        Ok("image/heic")
    } else if bytes.starts_with(b"PK\x03\x04") {
        if word_xml(bytes).is_some() {
            Ok(DOCX)
        } else {
            Err(CoreError::Invalid("of Office files only Word documents (.docx) can be kept; save a spreadsheet or presentation as PDF first".into()))
        }
    } else if std::str::from_utf8(bytes).is_ok_and(|text| !text.contains('\0')) {
        Ok("text/plain")
    } else {
        Err(CoreError::Invalid("only PDF, Word (.docx), image (PNG, JPEG, GIF, WebP, TIFF, HEIC) and plain text or CSV files can be kept as documents".into()))
    }
}

pub const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

/// Whether a picture a model can be shown as it is.
pub fn is_viewable_image(media_type: &str) -> bool {
    matches!(media_type, "image/png" | "image/jpeg" | "image/gif" | "image/webp")
}

/// The main part of a Word document, when the file is one.
fn word_xml(bytes: &[u8]) -> Option<String> {
    use std::io::Read;
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    let part = archive.by_name("word/document.xml").ok()?;
    let mut xml = String::new();
    // A cap, so that a file built to expand without end cannot exhaust memory.
    part.take(4 * MAX_TEXT_BYTES as u64).read_to_string(&mut xml).ok()?;
    Some(xml)
}

/// The words of a Word document: its text runs, with paragraphs, breaks and table cells kept apart.
fn word_text(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    let mut in_text = false;
    while let Some(open) = rest.find('<') {
        if in_text {
            out.push_str(&rest[..open].replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'"));
        }
        let Some(close) = rest[open..].find('>') else { break };
        let tag = &rest[open + 1..open + close];
        let name = tag.trim_start_matches('/').split([' ', '/']).next().unwrap_or("");
        match name {
            "w:t" => in_text = !tag.starts_with('/') && !tag.ends_with('/'),
            "w:p" if tag.starts_with('/') => out.push('\n'),
            "w:br" | "w:cr" => out.push('\n'),
            "w:tab" => out.push(' '),
            "w:tc" if tag.starts_with('/') => out.push(' '),
            _ => {}
        }
        rest = &rest[open + close + 1..];
    }
    out
}

/// The text inside a document, or `None` when it has none that can be read
/// without a model, as with a scan or a photo. May take a moment for a long PDF.
pub fn extract_text(media_type: &str, bytes: &[u8]) -> Option<String> {
    let text = match media_type {
        "application/pdf" => {
            // The PDF library can panic on a malformed file; that must not take the app down.
            let owned = bytes.to_vec();
            std::panic::catch_unwind(move || pdf_extract::extract_text_from_mem(&owned).ok()).ok().flatten()?
        }
        "text/plain" => String::from_utf8_lossy(bytes).into_owned(),
        DOCX => word_text(&word_xml(bytes)?),
        _ => return None,
    };
    tidy(&text)
}

/// A PDF's text row by row, as it looks on the page. The order in which a PDF holds its text can give a table one column
/// after the other, and then nothing says which name belongs to which amount.
pub fn pdf_rows(bytes: &[u8]) -> Option<String> {
    let owned = bytes.to_vec();
    let text = std::panic::catch_unwind(move || {
        let mut document = pdf_extract::Document::load_mem(&owned).ok()?;
        if document.is_encrypted() {
            document.decrypt("").ok()?;
        }
        let mut rows = Rows::default();
        pdf_extract::output_doc(&document, &mut rows).ok()?;
        Some(rows.out)
    });
    tidy(&text.ok().flatten()?)
}

/// A piece of text and where it stands on the page.
struct Piece {
    x: f64,
    end: f64,
    y: f64,
    size: f64,
    text: String,
}

#[derive(Default)]
struct Rows {
    page: Vec<Piece>,
    /// Whether the next character begins a piece of its own.
    apart: bool,
    out: String,
}

impl pdf_extract::OutputDev for Rows {
    fn begin_page(&mut self, _: u32, _: &pdf_extract::MediaBox, _: Option<(f64, f64, f64, f64)>) -> Result<(), pdf_extract::OutputError> {
        Ok(())
    }

    fn output_character(&mut self, at: &pdf_extract::Transform, width: f64, _: f64, font_size: f64, text: &str) -> Result<(), pdf_extract::OutputError> {
        let size = (font_size * (at.m11 + at.m21) * font_size * (at.m12 + at.m22)).abs().sqrt();
        let (x, y) = (at.m31, at.m32);
        let end = x + width * size;
        match self.page.last_mut() {
            Some(piece) if !self.apart && (piece.y - y).abs() < size * 0.1 && (x - piece.end).abs() < size => {
                piece.text.push_str(text);
                piece.end = end;
            }
            _ => self.page.push(Piece { x, end, y, size, text: text.to_string() }),
        }
        self.apart = false;
        Ok(())
    }

    fn begin_word(&mut self) -> Result<(), pdf_extract::OutputError> {
        self.apart = true;
        Ok(())
    }

    fn end_word(&mut self) -> Result<(), pdf_extract::OutputError> {
        Ok(())
    }

    fn end_line(&mut self) -> Result<(), pdf_extract::OutputError> {
        Ok(())
    }

    fn end_page(&mut self) -> Result<(), pdf_extract::OutputError> {
        let mut page = std::mem::take(&mut self.page);
        // Up is positive on a PDF's page.
        page.sort_by(|a, b| b.y.total_cmp(&a.y));
        let mut rest = page.into_iter().peekable();
        while let Some(first) = rest.next() {
            let (y, near) = (first.y, first.size * 0.4);
            let mut row = vec![first];
            while let Some(piece) = rest.next_if(|p| y - p.y <= near) {
                row.push(piece);
            }
            row.sort_by(|a, b| a.x.total_cmp(&b.x));
            let mut end = f64::MAX;
            for piece in row {
                let gap = piece.x - end;
                self.out.push_str(if gap > piece.size * 1.5 { "   " } else if gap > piece.size * 0.1 { " " } else { "" });
                self.out.push_str(&piece.text);
                end = piece.end;
            }
            self.out.push('\n');
        }
        self.out.push('\n');
        Ok(())
    }
}

fn tidy(text: &str) -> Option<String> {
    // Some PDFs give a NUL where a hyphen is printed.
    let mut text = text.replace('\r', "").replace('\0', "-");
    if text.trim().is_empty() {
        return None;
    }
    if text.len() > MAX_TEXT_BYTES {
        let mut cut = MAX_TEXT_BYTES;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
    Some(text)
}

/// Text reduced to what must agree for two readings to count as the same:
/// lower case, with every run of spaces and line breaks as one space.
pub fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Whether `quote` appears in `text` as written, allowing only for case and spacing.
/// This is how a value a model says it read is checked against the document.
pub fn appears_in(text: &str, quote: &str) -> bool {
    let quote = normalize(quote);
    !quote.is_empty() && normalize(text).contains(&quote)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-page PDF with each piece of text at its place, in the order given.
    fn pdf(pieces: &[(i32, i32, &str)]) -> Vec<u8> {
        let content: String = pieces.iter().map(|(x, y, text)| format!("BT /F1 9 Tf {x} {y} Td ({text}) Tj ET\n")).collect();
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [4 0 R] /Count 1 >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        ];
        let mut out = "%PDF-1.4\n".to_string();
        let mut table = String::new();
        for (i, object) in objects.iter().enumerate() {
            table.push_str(&format!("{:010} 00000 n \n", out.len()));
            out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", i + 1));
        }
        let start = out.len();
        out.push_str(&format!("xref\n0 6\n0000000000 65535 f \n{table}trailer << /Size 6 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"));
        out.into_bytes()
    }

    #[test]
    fn a_table_written_column_by_column_is_read_row_by_row() {
        let bytes = pdf(&[(50, 700, "04/03"), (50, 687, "04/17"), (100, 700, "Payco Transfer"), (100, 687, "Hostco"), (140, 687, "Refund"), (500, 700, "2,500.00"), (500, 687, "1,000.00")]);
        let rows: Vec<String> = pdf_rows(&bytes).unwrap().lines().filter(|l| !l.is_empty()).map(normalize).collect();
        assert_eq!(rows, ["04/03 payco transfer 2,500.00", "04/17 hostco refund 1,000.00"]);
        assert_eq!(pdf_rows(b"%PDF-1.7 not really"), None);
    }

    #[test]
    fn kinds_come_from_content() {
        assert_eq!(media_type(b"%PDF-1.7 ...").unwrap(), "application/pdf");
        assert_eq!(media_type(&[0x89, b'P', b'N', b'G', 1, 2]).unwrap(), "image/png");
        assert_eq!(media_type(b"Date,Amount\n1,2\n").unwrap(), "text/plain");
        assert!(media_type(b"").is_err());
        assert_eq!(media_type(b"RIFF\x10\0\0\0WEBPVP8 ").unwrap(), "image/webp");
        assert!(media_type(b"PK\x03\x04 not a real archive").is_err());
        assert!(media_type(&[0u8, 159, 146, 150]).is_err());
    }

    #[test]
    fn a_word_document_gives_its_text() {
        use std::io::Write;
        let mut file = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        file.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
        let xml = r#"<w:document><w:body><w:p><w:r><w:t>Invoice 1042</w:t></w:r></w:p><w:p><w:r><w:t xml:space="preserve">Smith &amp; Sons </w:t></w:r><w:r><w:t>LLC</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Total</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>$25.00</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#;
        file.write_all(xml.as_bytes()).unwrap();
        let bytes = file.finish().unwrap().into_inner();
        assert_eq!(media_type(&bytes).unwrap(), DOCX);
        let text = extract_text(DOCX, &bytes).unwrap();
        assert!(appears_in(&text, "Invoice 1042 Smith & Sons LLC Total $25.00"), "{text:?}");
    }

    #[test]
    fn text_is_read_and_quotes_are_checked_against_it() {
        let text = extract_text("text/plain", b"Invoice 1042\r\nGoogle  Cloud\r\nTotal   $25.00\r\n").unwrap();
        assert!(appears_in(&text, "google cloud") && appears_in(&text, "Total $25.00"));
        assert!(!appears_in(&text, "Total $26.00") && !appears_in(&text, "  "));
        assert_eq!(extract_text("image/png", b"x"), None);
        assert_eq!(extract_text("text/plain", b"  \n "), None);
        // A broken PDF yields no text and no crash.
        assert_eq!(extract_text("application/pdf", b"%PDF-1.7 not really"), None);
    }
}
