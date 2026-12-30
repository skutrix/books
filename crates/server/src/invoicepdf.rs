//! The page of an invoice or a credit note as a PDF.
//!
//! The same paper always gives the same bytes. Text is set glyph by glyph in one font, which has the Latin, Greek and
//! Cyrillic letters. What it does not have is refused by name, since a customer would see an empty box in its place.

use std::sync::LazyLock;

use skutrix_books_core::invoices::ONE;
use skutrix_books_core::{CoreError, CoreResult};
use skutrix_books_store::{dollars, Paper};
use chrono::NaiveDate;
use krilla::color::rgb;
use krilla::action::LinkAction;
use krilla::annotation::{Annotation, LinkAnnotation, Target};
use krilla::geom::{PathBuilder, Point, Rect, Size, Transform};
use krilla::image::Image;
use krilla::metadata::Metadata;
use krilla::page::PageSettings;
use krilla::paint::{Fill, Stroke};
use krilla::text::{Font, GlyphId, KrillaGlyph};
use krilla::Document;
use skrifa::charmap::Charmap;
use skrifa::instance::{LocationRef, Size as FontSize};
use skrifa::metrics::GlyphMetrics;
use skrifa::{FontRef, MetadataProvider};

/// US Letter, in points.
const WIDTH: f32 = 612.0;
const HEIGHT: f32 = 792.0;
const MARGIN: f32 = 54.0;
const RIGHT: f32 = WIDTH - MARGIN;
/// Where the lower part of the page is left to the page number.
const BOTTOM: f32 = HEIGHT - 72.0;
const FACTS: f32 = 350.0;
const QUANTITY: f32 = 392.0;
const PRICE: f32 = 474.0;
const BODY: f32 = 9.5;
const LINE: f32 = 13.5;

type Rgb = (u8, u8, u8);
const INK: Rgb = (23, 33, 29);
const MUTED: Rgb = (90, 103, 97);
const RULE: Rgb = (212, 220, 216);

struct Face {
    font: Font,
    letters: Charmap<'static>,
    widths: GlyphMetrics<'static>,
}

impl Face {
    fn load(bytes: &'static [u8]) -> Face {
        // The files are part of the program, and the tests draw with both.
        let face = FontRef::new(bytes).expect("the font is complete");
        // At size one, widths come as parts of the font size.
        Face { font: Font::new(bytes.into(), 0).expect("the font is complete"), letters: face.charmap(), widths: face.glyph_metrics(FontSize::new(1.0), LocationRef::default()) }
    }

    fn glyphs(&self, text: &str) -> Vec<KrillaGlyph> {
        text.char_indices()
            .map(|(at, c)| {
                let glyph = self.letters.map(c).unwrap_or_default();
                let advance = self.widths.advance_width(glyph).unwrap_or_default();
                KrillaGlyph::new(GlyphId::new(glyph.to_u32()), advance, 0.0, 0.0, 0.0, at..at + c.len_utf8(), None)
            })
            .collect()
    }

    fn width(&self, text: &str, size: f32) -> f32 {
        self.glyphs(text).iter().map(|g| g.x_advance * size).sum()
    }

    /// Breaks text into lines that fit, at spaces where it can and inside a word where it must.
    fn wrap(&self, text: &str, size: f32, width: f32) -> Vec<String> {
        let mut lines = Vec::new();
        for paragraph in text.lines() {
            let mut line = String::new();
            for word in paragraph.split_whitespace() {
                let longer = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if self.width(&longer, size) <= width {
                    line = longer;
                    continue;
                }
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                for c in word.chars() {
                    line.push(c);
                    if self.width(&line, size) > width {
                        line.pop();
                        lines.push(std::mem::replace(&mut line, c.to_string()));
                    }
                }
            }
            lines.push(line);
        }
        lines
    }
}

static REGULAR: LazyLock<Face> = LazyLock::new(|| Face::load(include_bytes!("../assets/noto-sans/NotoSans-Regular.ttf")));
static BOLD: LazyLock<Face> = LazyLock::new(|| Face::load(include_bytes!("../assets/noto-sans/NotoSans-Bold.ttf")));

enum Mark {
    Text { x: f32, y: f32, face: &'static Face, size: f32, color: Rgb, text: String },
    Rule { y: f32, from: f32, color: Rgb, weight: f32 },
    Logo { width: f32, height: f32 },
    /// Makes the text at this place open an address.
    Link { y: f32, width: f32, url: String },
}

/// The pages while they are filled. `y` is the baseline of the next line.
struct Pages {
    pages: Vec<Vec<Mark>>,
    y: f32,
}

impl Pages {
    fn text(&mut self, x: f32, face: &'static Face, size: f32, color: Rgb, text: &str) {
        let y = self.y;
        self.put(Mark::Text { x, y, face, size, color, text: text.into() });
    }

    fn right(&mut self, x: f32, face: &'static Face, size: f32, color: Rgb, text: &str) {
        self.text(x - face.width(text, size), face, size, color, text);
    }

    fn rule(&mut self, y: f32, from: f32, color: Rgb, weight: f32) {
        self.put(Mark::Rule { y, from, color, weight });
    }

    /// A line of text that opens an address.
    fn link(&mut self, face: &'static Face, size: f32, color: Rgb, text: &str, url: &str) {
        let y = self.y;
        self.text(MARGIN, face, size, color, text);
        self.put(Mark::Link { y: y - size, width: face.width(text, size), url: url.into() });
        self.y += LINE;
    }

    fn put(&mut self, mark: Mark) {
        self.pages.last_mut().expect("there is always a page").push(mark);
    }

    /// Starts a new page when there is no room for `height` more. Says whether it did.
    fn make_room(&mut self, height: f32) -> bool {
        if self.y + height <= BOTTOM {
            return false;
        }
        self.pages.push(Vec::new());
        self.y = MARGIN + 12.0;
        true
    }

    /// Lines of text under a small heading, across as many pages as they need.
    fn block(&mut self, heading: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        self.make_room(LINE * 2.0);
        self.text(MARGIN, &BOLD, BODY, INK, heading);
        self.y += LINE;
        for line in REGULAR.wrap(text, BODY, RIGHT - MARGIN) {
            self.make_room(0.0);
            self.text(MARGIN, &REGULAR, BODY, INK, &line);
            self.y += LINE;
        }
        self.y += 10.0;
    }
}

fn invalid<T>(message: impl Into<String>) -> CoreResult<T> {
    Err(CoreError::Invalid(message.into()))
}

fn color(text: &str) -> Rgb {
    let part = |at: usize| text.get(at..at + 2).and_then(|h| u8::from_str_radix(h, 16).ok());
    match (part(1), part(3), part(5)) {
        (Some(r), Some(g), Some(b)) => (r, g, b),
        _ => INK,
    }
}

fn long_date(day: NaiveDate) -> String {
    day.format("%B %-d, %Y").to_string()
}

/// "2", "1.5" or "0.125".
fn quantity(thousandths: i64) -> String {
    let text = format!("{}.{:03}", thousandths / ONE, thousandths % ONE);
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// "8.875%"
fn percent(ppm: i64) -> String {
    let text = format!("{}.{:04}", ppm / 10_000, ppm % 10_000);
    format!("{}%", text.trim_end_matches('0').trim_end_matches('.'))
}

fn ensure_printable(paper: &Paper) -> CoreResult<()> {
    let head = &paper.letterhead;
    let mut texts = vec![
        ("your company's details", format!("{}{}{}{}{}{}", head.name, head.address, head.contact, head.tax_id, head.payment_instructions, head.footer)),
        ("the customer's details", format!("{}{}{}", paper.bill_to.name, paper.bill_to.address, paper.bill_to.tax_id)),
        ("the reference or note", format!("{}{}{}", paper.reference, paper.note, paper.credits.as_ref().map_or("", |c| c.1.as_str()))),
        ("the name of a tax", paper.taxes.iter().map(|t| t.name.as_str()).collect()),
    ];
    texts.extend(paper.lines.iter().map(|l| ("a line's description", l.description.clone())));
    texts.iter().try_for_each(|(place, text)| check_text(place, text))
}

/// Whether the PDF can show a text, asked before it becomes permanent.
pub fn check_text(place: &str, text: &str) -> CoreResult<()> {
    match text.chars().find(|c| !c.is_whitespace() && (c.is_control() || BOLD.letters.map(*c).is_none() || REGULAR.letters.map(*c).is_none())) {
        Some(c) => invalid(format!("the PDF cannot show the character \"{c}\" in {place}; write it with Latin, Greek or Cyrillic letters")),
        None => Ok(()),
    }
}

fn read_logo(logo: &(String, Vec<u8>)) -> CoreResult<Image> {
    let bytes = logo.1.clone().into();
    let image = if logo.0 == "image/png" { Image::from_png(bytes, true) } else { Image::from_jpeg(bytes, true) };
    image.or_else(|e| invalid(format!("the logo could not be read ({e}); save it again as PNG and choose it in the invoice settings")))
}

/// Whether a picture can be drawn on an invoice, asked before it is kept.
pub fn check_logo(bytes: &[u8]) -> CoreResult<()> {
    let kind = if bytes.starts_with(b"\x89PNG") { "image/png" } else { "image/jpeg" };
    let logo = Some((kind.to_string(), bytes.to_vec()));
    // Some damage shows only when the picture is written.
    let mut page = Vec::new();
    let image = read_logo(logo.as_ref().expect("it was just given"))?;
    page.push(Mark::Logo { width: 10.0, height: 10.0 });
    write(vec![page], Some(image), Metadata::new()).map(|_| ())
}

fn lay_out(paper: &Paper, logo: Option<&Image>) -> Vec<Vec<Mark>> {
    let head = &paper.letterhead;
    let accent = color(&head.color);
    let mut p = Pages { pages: vec![Vec::new()], y: MARGIN + 16.0 };

    let title = match (&paper.credits, &paper.number) {
        (Some(_), _) => "Credit note",
        (None, Some(_)) => "Invoice",
        (None, None) => "Draft invoice",
    };
    p.right(RIGHT, &BOLD, 22.0, accent, title);
    if let Some(image) = logo {
        let (w, h) = (image.size().0.max(1) as f32, image.size().1.max(1) as f32);
        let scale = (180.0 / w).min(56.0 / h);
        p.put(Mark::Logo { width: w * scale, height: h * scale });
        p.y = MARGIN + h * scale + 20.0;
    }
    // The company on the left.
    let name_size = if logo.is_some() { 11.0 } else { 15.0 };
    for line in BOLD.wrap(&head.name, name_size, FACTS - MARGIN - 40.0) {
        p.text(MARGIN, &BOLD, name_size, INK, &line);
        p.y += name_size * 1.35;
    }
    for text in [&head.address, &head.contact, &head.tax_id] {
        for line in REGULAR.wrap(text, BODY, FACTS - MARGIN - 40.0) {
            p.text(MARGIN, &REGULAR, BODY, MUTED, &line);
            p.y += LINE;
        }
    }
    let company_ends = p.y;

    // What it is and when, on the right.
    let mut facts = Vec::new();
    match &paper.credits {
        Some((invoice, _)) => {
            facts.push(("Credit note", paper.number.clone().unwrap_or_default()));
            facts.push(("For invoice", invoice.clone()));
        }
        None => facts.push(("Invoice", paper.number.clone().unwrap_or_else(|| "Not issued yet".into()))),
    }
    facts.push(("Date", long_date(paper.issue_date)));
    if let Some(due) = paper.due_date {
        facts.push(("Due", long_date(due)));
    }
    if !paper.reference.is_empty() {
        facts.push(("Your reference", paper.reference.clone()));
    }
    p.y = MARGIN + 46.0;
    for (label, value) in facts {
        p.text(FACTS, &REGULAR, BODY, MUTED, label);
        for line in REGULAR.wrap(&value, BODY, RIGHT - FACTS - 86.0) {
            p.right(RIGHT, &BOLD, BODY, INK, &line);
            p.y += LINE;
        }
    }

    p.y = p.y.max(company_ends) + 22.0;
    p.text(MARGIN, &REGULAR, BODY, MUTED, if paper.credits.is_some() { "Credit to" } else { "Bill to" });
    p.y += LINE + 1.0;
    for line in BOLD.wrap(&paper.bill_to.name, 11.0, RIGHT - MARGIN) {
        p.text(MARGIN, &BOLD, 11.0, INK, &line);
        p.y += LINE + 1.0;
    }
    for text in [&paper.bill_to.address, &paper.bill_to.tax_id] {
        for line in REGULAR.wrap(text, BODY, RIGHT - MARGIN) {
            p.text(MARGIN, &REGULAR, BODY, INK, &line);
            p.y += LINE;
        }
    }
    if let Some((_, reason)) = &paper.credits {
        p.y += 14.0;
        p.block("Reason", reason);
    }

    p.y += 20.0;
    let priced = paper.lines.iter().any(|l| l.unit_price_cents.is_some());
    let header = |p: &mut Pages| {
        p.text(MARGIN, &BOLD, BODY, accent, "Description");
        if priced {
            p.right(QUANTITY, &BOLD, BODY, accent, "Quantity");
            p.right(PRICE, &BOLD, BODY, accent, "Price");
        }
        p.right(RIGHT, &BOLD, BODY, accent, "Amount");
        let y = p.y + 6.0;
        p.rule(y, MARGIN, accent, 1.0);
        p.y += 21.0;
    };
    p.make_room(60.0);
    header(&mut p);
    for line in &paper.lines {
        let described = REGULAR.wrap(&line.description, BODY, if priced { QUANTITY - MARGIN - 70.0 } else { PRICE - MARGIN });
        // The amount stays with the first line of its description.
        if p.make_room(LINE * described.len().min(3) as f32) {
            header(&mut p);
        }
        if let (Some(count), Some(price)) = (line.quantity, line.unit_price_cents) {
            p.right(QUANTITY, &REGULAR, BODY, INK, &quantity(count));
            p.right(PRICE, &REGULAR, BODY, INK, &dollars(price));
        }
        p.right(RIGHT, &REGULAR, BODY, INK, &dollars(line.amount_cents));
        for text in described {
            if p.make_room(0.0) {
                header(&mut p);
            }
            p.text(MARGIN, &REGULAR, BODY, INK, &text);
            p.y += LINE;
        }
        let y = p.y - 6.0;
        p.rule(y, MARGIN, RULE, 0.5);
        p.y += 9.0;
    }

    p.y += 4.0;
    p.make_room(LINE * (paper.taxes.len() as f32 + 1.0) + 34.0);
    if !paper.taxes.is_empty() {
        let mut rows = vec![("Before tax".to_string(), paper.net_cents)];
        rows.extend(paper.taxes.iter().map(|t| (format!("{} ({})", t.name, percent(t.rate_ppm)), t.tax_cents)));
        for (label, cents) in rows {
            let lines = REGULAR.wrap(&label, BODY, RIGHT - FACTS - 80.0);
            p.right(RIGHT, &REGULAR, BODY, INK, &dollars(cents));
            for line in lines {
                p.text(FACTS, &REGULAR, BODY, MUTED, &line);
                p.y += LINE;
            }
        }
        p.y += 6.0;
    }
    let y = p.y - 10.0;
    p.rule(y, FACTS, accent, 1.0);
    p.y += 8.0;
    p.text(FACTS, &BOLD, 12.0, INK, if paper.credits.is_some() { "Total credit" } else { "Total due" });
    p.right(RIGHT, &BOLD, 12.0, INK, &dollars(paper.total_cents));
    p.y += 38.0;

    if let Some(pay) = &paper.pay_online {
        p.make_room(LINE * 2.0);
        p.link(&BOLD, 11.0, accent, &format!("Pay online with {}", pay.service), &pay.url);
        for line in REGULAR.wrap(&pay.url, BODY, RIGHT - MARGIN) {
            p.make_room(0.0);
            p.link(&REGULAR, BODY, INK, &line, &pay.url);
        }
        p.y += 10.0;
    }
    p.block("Note", &paper.note);
    p.block("How to pay", &head.payment_instructions);
    if !head.footer.is_empty() {
        for line in REGULAR.wrap(&head.footer, 8.5, RIGHT - MARGIN) {
            p.make_room(0.0);
            p.text(MARGIN, &REGULAR, 8.5, MUTED, &line);
            p.y += 12.0;
        }
    }

    let count = p.pages.len();
    if count > 1 {
        let name = paper.number.as_deref().unwrap_or(title);
        for (i, page) in p.pages.iter_mut().enumerate() {
            let text = format!("{name}, page {} of {count}", i + 1);
            page.push(Mark::Text { x: RIGHT - REGULAR.width(&text, 8.5), y: HEIGHT - 40.0, face: &REGULAR, size: 8.5, color: MUTED, text });
        }
    }
    p.pages
}

fn write(pages: Vec<Vec<Mark>>, logo: Option<Image>, about: Metadata) -> CoreResult<Vec<u8>> {
    let unwritable = || CoreError::Invalid("the PDF could not be made".into());
    let mut document = Document::new();
    document.set_metadata(about);
    for marks in pages {
        let mut page = document.start_page_with(PageSettings::from_wh(WIDTH, HEIGHT).ok_or_else(unwritable)?);
        let mut links = Vec::new();
        let mut surface = page.surface();
        for mark in marks {
            match mark {
                Mark::Text { x, y, face, size, color, text } => {
                    surface.set_fill(Some(Fill { paint: rgb::Color::new(color.0, color.1, color.2).into(), ..Default::default() }));
                    surface.set_stroke(None);
                    surface.draw_glyphs(Point::from_xy(x, y), &face.glyphs(&text), face.font.clone(), &text, size, false);
                }
                Mark::Rule { y, from, color, weight } => {
                    let mut line = PathBuilder::new();
                    line.move_to(from, y);
                    line.line_to(RIGHT, y);
                    surface.set_fill(None);
                    surface.set_stroke(Some(Stroke { paint: rgb::Color::new(color.0, color.1, color.2).into(), width: weight, ..Default::default() }));
                    surface.draw_path(&line.finish().ok_or_else(unwritable)?);
                }
                Mark::Logo { width, height } => {
                    let (Some(image), Some(size)) = (logo.clone(), Size::from_wh(width, height)) else { continue };
                    surface.push_transform(&Transform::from_translate(MARGIN, MARGIN));
                    surface.draw_image(image, size);
                    surface.pop();
                }
                Mark::Link { y, width, url } => {
                    let place = Rect::from_xywh(MARGIN, y, width, LINE).ok_or_else(unwritable)?;
                    let target = Target::Action(LinkAction::new(url).into());
                    links.push(Annotation::new_link(LinkAnnotation::new(place, target), Some("Pay this invoice online".into())));
                }
            }
        }
        surface.finish();
        links.into_iter().for_each(|link| page.add_annotation(link));
        page.finish();
    }
    document.finish().map_err(|e| CoreError::Invalid(format!("the PDF could not be made: {e:?}")))
}

/// Draws the paper. Fails, saying why, when something on it cannot be printed.
pub fn render(paper: &Paper) -> CoreResult<Vec<u8>> {
    ensure_printable(paper)?;
    let logo = paper.logo.as_ref().map(read_logo).transpose()?;
    let title = match (&paper.credits, &paper.number) {
        (Some(_), number) => format!("Credit note {}", number.as_deref().unwrap_or_default()),
        (None, Some(number)) => format!("Invoice {number}"),
        (None, None) => "Draft invoice".into(),
    };
    let about = Metadata::new().title(title).authors(vec![paper.letterhead.name.clone()]).language("en".into());
    write(lay_out(paper, logo.as_ref()), logo, about)
}

/// What the file is called when it is saved.
pub fn filename(paper: &Paper) -> String {
    let name = match &paper.number {
        Some(number) => format!("{number} {}", paper.bill_to.name),
        None => format!("Draft invoice {}", paper.bill_to.name),
    };
    format!("{}.pdf", skutrix_books_core::filing::safe_name(&name, 100, "invoice"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use skutrix_books_core::doctext::{extract_text, media_type};
    use skutrix_books_core::invoices::TaxTotal;
    use skutrix_books_store::{BillTo, Letterhead, PaperLine, PayOnline};

    fn paper(lines: usize) -> Paper {
        let day = |d| NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
        Paper {
            number: Some("INV-1001".into()),
            credits: None,
            issue_date: day(1),
            due_date: Some(day(31)),
            reference: "PO 77".into(),
            letterhead: Letterhead {
                name: "Acme Inc".into(),
                address: "1 Example Street\nSpringfield".into(),
                contact: "billing@example.com".into(),
                tax_id: String::new(),
                color: "#1f6b4f".into(),
                payment_instructions: "Bank transfer to Example Bank".into(),
                footer: "Thank you".into(),
            },
            logo: None,
            bill_to: BillTo { name: "Zoë Łukasz & Σία".into(), address: "2 Example Street".into(), tax_id: String::new() },
            lines: (1..=lines)
                .map(|n| PaperLine { description: format!("Consulting day {n}"), quantity: Some(1_500), unit_price_cents: Some(100_000), amount_cents: 150_000 })
                .collect(),
            net_cents: 150_000 * lines as i64,
            taxes: vec![TaxTotal { name: "State".into(), rate_ppm: 88_750, base_cents: 150_000, tax_cents: 13_313 }],
            total_cents: 150_000 * lines as i64 + 13_313,
            note: String::new(),
            pay_online: Some(PayOnline { service: "Stripe".into(), url: "https://pay.example.com/an-invented-link".into() }),
        }
    }

    fn text_of(pdf: &[u8]) -> String {
        extract_text(media_type(pdf).unwrap(), pdf).unwrap().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn everything_on_the_paper_can_be_read_from_the_pdf() {
        let pdf = render(&paper(1)).unwrap();
        let text = text_of(&pdf);
        for shown in ["Acme Inc", "Zoë Łukasz & Σία", "INV-1001", "March 1, 2026", "March 31, 2026", "PO 77", "Consulting day 1", "1.5", "$1,000.00", "$1,500.00", "State (8.875%)", "$133.13", "$1,633.13", "How to pay", "Example Bank", "Pay online with Stripe", "https://pay.example.com/an-invented-link"] {
            assert!(text.contains(shown), "{shown} is not in: {text}");
        }
        assert_eq!(pdf, render(&paper(1)).unwrap());
        assert!(pdf.windows(4).any(|w| w == b"/URI"), "the link opens");
        assert!(!text_of(&render(&Paper { pay_online: None, ..paper(1) }).unwrap()).contains("Pay online"));
    }

    #[test]
    fn a_long_invoice_goes_on_over_pages_and_loses_no_line() {
        let text = text_of(&render(&paper(90)).unwrap());
        assert!((1..=90).all(|n| text.contains(&format!("Consulting day {n}"))), "{text}");
        assert!(text.contains("INV-1001, page 4 of 4") && text.contains("$135,133.13"), "{text}");
    }

    #[test]
    fn a_draft_and_a_credit_note_say_what_they_are() {
        let draft = text_of(&render(&Paper { number: None, ..paper(1) }).unwrap());
        assert!(draft.contains("Draft invoice") && draft.contains("Not issued yet"));
        let note = Paper { number: Some("CN-1".into()), credits: Some(("INV-1001".into(), "Not delivered".into())), due_date: None, ..paper(1) };
        let text = text_of(&render(&note).unwrap());
        assert!(text.contains("Credit note") && text.contains("Not delivered") && text.contains("Total credit"), "{text}");
        assert_eq!(filename(&note), "CN-1 Zoë Łukasz & Σία.pdf");
    }

    #[test]
    fn a_character_the_font_lacks_is_refused_by_name() {
        let mut paper = paper(1);
        paper.bill_to.name = "漢字".into();
        let refused = render(&paper).unwrap_err().to_string();
        assert!(refused.contains('漢') && refused.contains("the customer's details"), "{refused}");
    }

    #[test]
    fn a_word_longer_than_the_line_is_broken_and_keeps_every_letter() {
        let word = "W".repeat(200);
        let lines = REGULAR.wrap(&word, BODY, 100.0);
        assert!(lines.len() > 1 && lines.iter().all(|l| REGULAR.width(l, BODY) <= 100.0));
        assert_eq!(lines.concat(), word);
    }

    #[test]
    fn a_picture_that_cannot_be_drawn_is_refused_before_it_is_used() {
        assert!(check_logo(b"\x89PNG and nothing more").is_err());
        assert!(check_logo(b"\xff\xd8\xff not a picture").is_err());
    }
}
