//! A period of the books, or all of them, as one zip: a workbook that holds
//! everything in plain words, the journal in the form QuickBooks Online
//! imports, and the supporting files in folders by year, month and vendor.
//!
//! The workbook stands on its own. Records are named by what people see (entry
//! numbers, account codes, document numbers), never by the database's own ids,
//! and are linked from sheet to sheet. Keys and passwords are not in the books,
//! so none can end up here.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};

use skutrix_books_core::reports::ReportSection;
use skutrix_books_store::{BooksExport, ExportEntry, LineExtra, Store, StoreError};
use rust_xlsxwriter::{Color, ExcelDateTime, Format, FormatAlign, FormatBorder, Formula, Workbook, Worksheet, XlsxError};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// QuickBooks Online refuses a spreadsheet of 1,000 rows or more, its heading included.
const QUICKBOOKS_ROWS: usize = 998;
/// Excel accepts at most this many characters of text in a formula.
const FORMULA_TEXT: usize = 255;
/// Excel accepts 65,530 links in a sheet. Past this many, cells are written without one.
const LINKS: u32 = 60_000;
/// How many files a record's own row links to; the Attachments sheet links to them all.
const FILE_COLUMNS: usize = 10;

fn internal(e: impl std::fmt::Display) -> StoreError {
    StoreError::Conflict(format!("the export could not be made: {e}"))
}

/// The name of the zip, without its extension.
pub fn name(books: &BooksExport) -> String {
    let what = if books.everything { "all books" } else { "books" };
    format!("{} {what} {} to {}", skutrix_books_core::filing::company_folder(&books.company.name), books.from, books.to)
}

/// Puts a finished file where the owner chose. An older file of that name is replaced only once this one is whole.
pub fn save(mut file: impl std::io::Read, to: &std::path::Path) -> std::io::Result<()> {
    let folder = to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let mut beside = tempfile::Builder::new().prefix(".skutrix-books-export-").tempfile_in(folder)?;
    std::io::copy(&mut file, &mut beside)?;
    beside.as_file().sync_all()?;
    beside.persist(to).map_err(|e| e.error)?;
    Ok(())
}

/// Where a document's file goes in the zip: as it is kept, without the company's folder.
fn file_path(stored_path: &str, id: i64, filename: &str) -> String {
    match stored_path.split_once('/') {
        Some((_, rest)) => format!("Files/{rest}"),
        None => format!("Files/Unfiled/{id} {}", skutrix_books_core::filing::safe_name(filename, 100, "document")),
    }
}

/// Builds the zip in a temporary file, which is gone once it is closed.
pub async fn build(store: &Store, books: BooksExport, with_files: bool) -> Result<File, StoreError> {
    let now = chrono::Local::now().naive_local();
    let mut zip = ZipWriter::new(tempfile::tempfile().map_err(internal)?);
    let stamp = {
        use chrono::{Datelike, Timelike};
        zip::DateTime::from_date_and_time(now.year() as u16, now.month() as u8, now.day() as u8, now.hour() as u8, now.minute() as u8, now.second() as u8).unwrap_or_default()
    };
    // Documents are already compressed, for the most part.
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored).last_modified_time(stamp);
    let packed = stored.compression_method(CompressionMethod::Deflated);

    let mut files: HashMap<i64, Result<String, String>> = HashMap::new();
    if with_files {
        for d in &books.documents {
            let id = d.document.id;
            // Each file is checked against its fingerprint. One that fails is named in the workbook, and the rest go on.
            let outcome = match store.document_file(books.company.id, id).await {
                Ok((document, bytes)) => {
                    let path = file_path(&document.stored_path, id, &document.filename);
                    let entry = path.clone();
                    zip = tokio::task::spawn_blocking(move || -> zip::result::ZipResult<_> {
                        zip.start_file(entry, stored)?;
                        zip.write_all(&bytes)?;
                        Ok(zip)
                    })
                    .await
                    .map_err(internal)?
                    .map_err(internal)?;
                    Ok(path)
                }
                Err(e) => Err(e.to_string()),
            };
            files.insert(id, outcome);
        }
    }

    tokio::task::spawn_blocking(move || -> Result<File, StoreError> {
        let workbook = workbook(&books, &files).map_err(internal)?;
        let mut add = |path: String, bytes: &[u8]| -> Result<(), StoreError> {
            zip.start_file(path, packed).map_err(internal)?;
            zip.write_all(bytes).map_err(internal)
        };
        add(format!("{}.xlsx", name(&books)), &workbook)?;
        let parts = quickbooks(&books.entries);
        let many = parts.len() > 1;
        for (i, part) in parts.iter().enumerate() {
            let number = if many { format!(" part {}", i + 1) } else { String::new() };
            add(format!("Import/QuickBooks Online journal{number}.csv"), part)?;
        }
        add("Read me.txt".into(), read_me(&books, with_files, parts.len()).as_bytes())?;
        let mut file = zip.finish().map_err(internal)?;
        file.seek(SeekFrom::Start(0)).map_err(internal)?;
        Ok(file)
    })
    .await
    .map_err(internal)?
}

fn cents(cents: i64) -> String {
    format!("{}.{:02}", cents / 100, cents % 100)
}

/// Text as a cell of a CSV file. A leading sign that a spreadsheet would take for a formula is set off with a space:
/// these words come from banks and vendors.
fn csv_text(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.starts_with(['=', '+', '-', '@']) {
        return format!(" {text}");
    }
    text
}

/// The journal in QuickBooks Online's columns. An entry is never split between two files.
fn quickbooks(entries: &[ExportEntry]) -> Vec<Vec<u8>> {
    let mut parts: Vec<(usize, csv::Writer<Vec<u8>>)> = Vec::new();
    for entry in entries {
        if parts.last().is_none_or(|(rows, _)| rows + entry.lines.len() > QUICKBOOKS_ROWS) {
            let mut out = csv::Writer::from_writer(Vec::new());
            out.write_record(["Journal No.", "Journal Date", "Account Name", "Debits", "Credits", "Description", "Name"]).expect("writes to memory");
            parts.push((0, out));
        }
        let (rows, out) = parts.last_mut().expect("just added");
        let date = chrono::NaiveDate::parse_from_str(&entry.entry_date, "%Y-%m-%d").map_or(entry.entry_date.clone(), |d| d.format("%m/%d/%Y").to_string());
        for line in &entry.lines {
            let amount = cents(line.amount_cents.abs());
            let (debit, credit) = if line.amount_cents >= 0 { (amount.as_str(), "") } else { ("", amount.as_str()) };
            let text = if line.memo.trim().is_empty() { &entry.memo } else { &line.memo };
            out.write_record([&entry.seq.to_string(), &date, &csv_text(&line.account_name), debit, credit, &csv_text(text), &csv_text(&entry.payee)]).expect("writes to memory");
            *rows += 1;
        }
    }
    parts.into_iter().map(|(_, out)| out.into_inner().expect("writes to memory")).collect()
}

fn read_me(books: &BooksExport, with_files: bool, parts: usize) -> String {
    let mut text = format!("{}\r\nBooks from {} to {}\r\n\r\n", books.company.name, books.from, books.to);
    text += &format!(
        "{}.xlsx\r\n  Everything in one workbook. Its first sheet lists the others and links to them.\r\n\r\n",
        name(books)
    );
    if with_files {
        text += "Files\r\n  Invoices, receipts and statements, in folders by year, month and vendor.\r\n  The workbook links to them. Extract the whole zip first, or the links do not open.\r\n\r\n";
    }
    if parts > 0 {
        text += "Import\r\n  The same journal for QuickBooks Online: Settings, Import data, Journal entries.\r\n  Dates are month/day/year. Accounts are matched by name, so add any that are missing first\r\n  (see the Accounts sheet), and turn off account numbers while importing.\r\n  Other programs: import the Journal sheet of the workbook and match its columns.\r\n";
        if parts > 1 {
            text += "  QuickBooks takes fewer than 1,000 rows at a time, so import the parts one after another.\r\n";
        }
        if books.opening.iter().any(|r| r.balance_cents != 0) {
            text += "  These books began before this period. Set the opening balances in the other program first:\r\n  they are in the Opening column of the Trial balance sheet.\r\n";
        }
    }
    text
}

/// The looks used across the sheets.
struct Style {
    title: Format,
    head: Format,
    head_right: Format,
    bold: Format,
    money: Format,
    total: Format,
    total_label: Format,
    date: Format,
    link: Format,
}

impl Style {
    fn new() -> Self {
        const MONEY: &str = "#,##0.00;-#,##0.00;0.00";
        let head = Format::new().set_bold().set_background_color(Color::RGB(0xE9EEEB)).set_border_bottom(FormatBorder::Thin);
        let total = Format::new().set_bold().set_border_top(FormatBorder::Thin);
        Style {
            title: Format::new().set_bold().set_font_size(14),
            head_right: head.clone().set_align(FormatAlign::Right),
            head,
            bold: Format::new().set_bold(),
            money: Format::new().set_num_format(MONEY),
            total: total.clone().set_num_format(MONEY),
            total_label: total,
            date: Format::new().set_num_format("yyyy-mm-dd").set_align(FormatAlign::Left),
            link: Format::new().set_font_color(Color::RGB(0x0B5CAD)).set_underline(rust_xlsxwriter::FormatUnderline::Single),
        }
    }
}

enum Cell<'a> {
    Text(&'a str),
    Owned(String),
    Number(i64),
    Money(i64),
    Date(&'a str),
    /// A path within the zip, and the words to show for it.
    File(&'a str, String),
    /// A number, or words, that lead to a row of another sheet when there is one.
    NumberTo(i64, Option<Place>),
    TextTo(&'a str, Option<Place>),
    Empty,
}
use Cell::*;

/// A row of a sheet, counted from 1 as Excel does.
#[derive(Debug, Clone, Copy)]
struct Place(&'static str, u32);

/// The rows records are written to, worked out before writing so that sheets can point ahead.
struct Places {
    entries: HashMap<i64, u32>,
    decisions: HashMap<i64, u32>,
    bank_lines: HashMap<i64, u32>,
    documents: HashMap<i64, u32>,
    vendors: HashMap<String, u32>,
    /// Where an account's part of the general ledger begins, by code.
    ledger: HashMap<String, u32>,
}

impl Places {
    fn of(books: &BooksExport) -> Self {
        let mut row = 2;
        let mut entries = HashMap::new();
        for e in &books.entries {
            entries.insert(e.seq, row);
            row += e.lines.len() as u32;
        }
        Places {
            entries,
            decisions: books.entries.iter().filter(|e| e.decision.is_some()).zip(2..).map(|(e, row)| (e.seq, row)).collect(),
            bank_lines: books.bank_lines.iter().zip(2..).map(|((_, t), row)| (t.id, row)).collect(),
            documents: books.documents.iter().zip(2..).map(|(d, row)| (d.document.id, row)).collect(),
            vendors: books.vendors.iter().zip(2..).flat_map(|(v, row)| std::iter::once(&v.name).chain(&v.names).map(move |n| (n.to_lowercase(), row))).collect(),
            ledger: HashMap::new(),
        }
    }

    fn entry(&self, seq: i64) -> Cell<'static> {
        NumberTo(seq, self.entries.get(&seq).map(|row| Place("Journal", *row)))
    }

    fn document(&self, id: i64) -> Cell<'static> {
        NumberTo(id, self.documents.get(&id).map(|row| Place("Documents", *row)))
    }

    fn vendor<'a>(&self, name: &'a str) -> Cell<'a> {
        TextTo(name, self.vendors.get(&name.to_lowercase()).map(|row| Place("Vendors", *row)))
    }

    fn account<'a>(&self, code: &'a str) -> Cell<'a> {
        TextTo(code, self.ledger.get(code).map(|row| Place("General ledger", *row)))
    }
}

fn dollars(cents: i64) -> f64 {
    cents as f64 / 100.0
}

/// One sheet, written from the top down.
struct Sheet<'w> {
    sheet: &'w mut Worksheet,
    style: &'w Style,
    row: u32,
    links: u32,
}

impl<'w> Sheet<'w> {
    fn new(book: &'w mut Workbook, style: &'w Style, name: &str, widths: &[f64]) -> Result<Self, XlsxError> {
        let sheet = book.add_worksheet();
        sheet.set_name(name)?;
        for (i, width) in widths.iter().enumerate() {
            sheet.set_column_width(i as u16, *width)?;
        }
        sheet.set_landscape().set_print_fit_to_pages(1, 0);
        Ok(Sheet { sheet, style, row: 0, links: 0 })
    }

    /// The headings. A name that starts with `>` is of a column of amounts.
    fn head<T: AsRef<str>>(&mut self, names: &[T]) -> Result<(), XlsxError> {
        for (i, name) in names.iter().map(AsRef::as_ref).enumerate() {
            match name.strip_prefix('>') {
                Some(name) => self.sheet.write_with_format(self.row, i as u16, name, &self.style.head_right)?,
                None => self.sheet.write_with_format(self.row, i as u16, name, &self.style.head)?,
            };
        }
        self.row += 1;
        Ok(())
    }

    fn cell(&mut self, column: usize, cell: &Cell) -> Result<(), XlsxError> {
        let (row, column) = (self.row, column as u16);
        match cell {
            Text(text) => self.text(row, column, text)?,
            Owned(text) => self.text(row, column, text)?,
            Number(n) => {
                self.sheet.write(row, column, *n)?;
            }
            Money(amount) => {
                self.sheet.write_with_format(row, column, dollars(*amount), &self.style.money)?;
            }
            Date(date) => match ExcelDateTime::parse_from_str(date) {
                Ok(date) => {
                    self.sheet.write_with_format(row, column, &date, &self.style.date)?;
                }
                Err(_) => self.text(row, column, date)?,
            },
            File(path, label) => {
                // A link relative to the workbook, which Excel offers only as a formula.
                if path.chars().count() <= FORMULA_TEXT && label.chars().count() <= FORMULA_TEXT {
                    let quoted = |t: &str| t.replace('"', "\"\"");
                    let link = Formula::new(format!("=HYPERLINK(\"{}\",\"{}\")", quoted(path), quoted(label))).set_result(label.as_str());
                    self.sheet.write_with_format(row, column, link, &self.style.link)?;
                } else {
                    self.text(row, column, path)?;
                }
            }
            NumberTo(n, to) => {
                let linked = self.link(row, column, *to)?;
                // Written over the link's own words, so that the column still sorts and filters as numbers.
                match linked {
                    true => self.sheet.write_with_format(row, column, *n, &self.style.link)?,
                    false => self.sheet.write(row, column, *n)?,
                };
            }
            TextTo(text, to) => {
                if !text.is_empty() && self.link(row, column, *to)? {
                    self.sheet.write_string_with_format(row, column, *text, &self.style.link)?;
                } else {
                    self.text(row, column, text)?;
                }
            }
            Empty => {}
        }
        Ok(())
    }

    /// Makes a cell lead to a place in the workbook. False when there is nowhere to go, or no room for another link.
    fn link(&mut self, row: u32, column: u16, to: Option<Place>) -> Result<bool, XlsxError> {
        let Some(Place(sheet, to)) = to.filter(|_| self.links < LINKS) else { return Ok(false) };
        self.sheet.write_url_with_text(row, column, format!("internal:'{sheet}'!A{to}").as_str(), sheet)?;
        self.links += 1;
        Ok(true)
    }

    fn text(&mut self, row: u32, column: u16, text: &str) -> Result<(), XlsxError> {
        if !text.is_empty() {
            // A cell holds at most 32,767 characters.
            self.sheet.write_string(row, column, text.chars().take(32_000).collect::<String>())?;
        }
        Ok(())
    }

    fn row(&mut self, cells: &[Cell]) -> Result<(), XlsxError> {
        for (i, cell) in cells.iter().enumerate() {
            self.cell(i, cell)?;
        }
        self.row += 1;
        Ok(())
    }

    fn label(&mut self, text: &str) -> Result<(), XlsxError> {
        self.sheet.write_with_format(self.row, 0, text, &self.style.bold)?;
        self.row += 1;
        Ok(())
    }

    /// Sums a column over the rows from `first` to the one above.
    fn sum(&mut self, column: u16, first: u32, total_cents: i64) -> Result<(), XlsxError> {
        if self.row == first {
            self.sheet.write_with_format(self.row, column, dollars(total_cents), &self.style.total)?;
            return Ok(());
        }
        let letter = (b'A' + column as u8) as char;
        let formula = Formula::new(format!("=SUM({letter}{}:{letter}{})", first + 1, self.row)).set_result(format!("{}", dollars(total_cents)));
        self.sheet.write_with_format(self.row, column, formula, &self.style.total)?;
        Ok(())
    }

    /// Keeps the headings in view and lets every column be filtered.
    fn table(&mut self, columns: u16) -> Result<(), XlsxError> {
        self.sheet.set_freeze_panes(1, 0)?;
        self.sheet.set_repeat_rows(0, 0)?;
        if self.row > 1 {
            self.sheet.autofilter(0, 0, self.row - 1, columns - 1)?;
        }
        Ok(())
    }
}

/// How many columns of files a sheet needs, given how many files each of its records has.
fn file_columns(counts: impl Iterator<Item = usize>) -> usize {
    counts.max().unwrap_or(0).clamp(1, FILE_COLUMNS)
}

fn file_heads(columns: usize) -> impl Iterator<Item = String> {
    (1..=columns).map(|n| if n == 1 { "Supporting file".into() } else { format!("Supporting file {n}") })
}

fn numbers(list: &[i64]) -> String {
    list.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ")
}

/// What an entry has to do with others.
fn relation(e: &ExportEntry) -> String {
    let mut parts = Vec::new();
    for (words, other) in [("Reverses", e.reverses), ("Reversed by", e.reversed_by), ("Corrects", e.corrects), ("Corrected by", e.corrected_by)] {
        if let Some(seq) = other {
            parts.push(format!("{words} #{seq}"));
        }
    }
    parts.join("; ")
}

fn entity(kind: &str) -> String {
    match kind {
        "c_corp" => "C corporation".into(),
        "s_corp" => "S corporation".into(),
        "llc" => "LLC".into(),
        other => other.replace('_', " "),
    }
}

fn capital(text: &str) -> String {
    let words = text.replace('_', " ");
    let mut chars = words.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().collect::<String>() + chars.as_str())
}

fn section(s: &mut Sheet, places: &Places, title: &str, section: &ReportSection) -> Result<(), XlsxError> {
    s.label(title)?;
    let first = s.row;
    for line in &section.lines {
        s.row(&[places.account(&line.code), Text(&line.name), Money(line.amount_cents)])?;
    }
    s.sheet.write_with_format(s.row, 0, "", &s.style.total_label)?;
    s.sheet.write_with_format(s.row, 1, format!("Total {}", title.to_lowercase()), &s.style.total_label)?;
    s.sum(2, first, section.total_cents)?;
    s.row += 2;
    Ok(())
}

/// The sheets after the summary, in order, and what each is for.
const SHEETS: &[(&str, &str)] = &[
    ("Journal", "Every entry, a row for each account it moves, with its files"),
    ("General ledger", "The same by account, with running balances"),
    ("Trial balance", "Each account at the start and the end"),
    ("Profit and loss", "Income and expenses"),
    ("Balance sheet", "What the company has and owes at the end"),
    ("Bank lines", "What banks and payment platforms reported, and the entry each line became"),
    ("Reconciliations", "Statement balances held against the books"),
    ("Documents", "Invoices, receipts and statements, with their files"),
    ("Attachments", "Which document supports which record: a row for each"),
    ("Without a document", "Expenses with no document attached, and why where none is needed"),
    ("Approvals", "Why each entry was booked, who proposed it and who approved it"),
    ("Accounts", "Chart of accounts"),
    ("Banks and platforms", "Where the bank lines come from, and how platforms are booked"),
    ("Vendors", "Who the company buys from"),
    ("Rules", "What is booked automatically"),
];

/// A link to a file of the zip, by its name.
fn file(path: &str) -> Cell<'_> {
    File(path, path.rsplit('/').next().unwrap_or(path).to_string())
}

/// Who did something, for a reader who does not know the app. Assistants keep the names the owner gave them.
fn who(label: &str) -> &str {
    match label {
        "local-ui" => "Owner",
        "rules engine" => "Skutrix Books (automatic)",
        other => other,
    }
}

/// Where a document stands, in words.
fn standing(state: &str) -> &'static str {
    match state {
        "matched" => "Supports a record",
        "looking" => "Waiting for its record",
        "unmatched" => "No record found",
        "needs_look" => "Needs a look",
        "no_charge" => "No charge",
        "unread" => "To be read",
        "in_review" => "Reading under review",
        "filed" => "Kept on file",
        "set_aside" => "Set aside",
        _ => "",
    }
}

fn workbook(books: &BooksExport, files: &HashMap<i64, Result<String, String>>) -> Result<Vec<u8>, XlsxError> {
    let style = Style::new();
    let mut book = Workbook::new();
    let debits: i64 = books.entries.iter().flat_map(|e| &e.lines).map(|l| l.amount_cents.max(0)).sum();
    let credits: i64 = books.entries.iter().flat_map(|e| &e.lines).map(|l| -l.amount_cents.min(0)).sum();
    let period = format!("{} to {}", books.from, books.to);
    let mut places = Places::of(books);
    let path_of = |id: i64| files.get(&id).and_then(|f| f.as_ref().ok()).map(String::as_str);

    // Summary
    let mut s = Sheet::new(&mut book, &style, "Summary", &[34.0, 70.0])?;
    s.sheet.set_portrait();
    let c = &books.company;
    s.sheet.write_with_format(0, 0, &c.name, &style.title)?;
    s.row = 1;
    s.row(&[Owned(format!("Books from {period}"))])?;
    s.row += 1;
    if !c.legal_name.is_empty() && c.legal_name != c.name {
        s.row(&[Text("Legal name"), Text(&c.legal_name)])?;
    }
    s.row(&[Text("Entity"), Owned(entity(&c.entity_type))])?;
    if !c.tax_id.is_empty() {
        s.row(&[Text("EIN"), Text(&c.tax_id)])?;
    }
    s.row(&[Text("Accounting method"), Owned(capital(&c.tax_basis))])?;
    s.row(&[Text("Currency"), Text(&c.base_currency)])?;
    s.row(&[Text("Locked through"), c.locked_through.as_deref().map_or(Text("Nothing is locked"), Date)])?;
    s.row(&[Text("Exported on"), Owned(chrono::Local::now().format("%Y-%m-%d %H:%M").to_string())])?;
    s.row += 1;
    s.label("In this period")?;
    s.row(&[Text("Journal entries"), Owned(books.entries.len().to_string())])?;
    s.row(&[Text("Total debits"), Owned(cents(debits))])?;
    s.row(&[Text("Total credits"), Owned(cents(credits))])?;
    s.row(&[Text("Documents"), Owned(books.documents.len().to_string())])?;
    s.row += 1;
    s.label("Checks")?;
    s.row(&[Text("Debits equal credits"), Text(if debits == credits { "Yes" } else { "NO" })])?;
    s.row(&[Text("Balance sheet balances"), Text(if books.balance_sheet.balanced { "Yes" } else { "NO" })])?;
    let chain = match &books.chain.problem {
        None => format!("Yes: all {} entries ever posted are in sequence and unaltered", books.chain.entries),
        Some(problem) => format!("NO: {problem}"),
    };
    s.row(&[Text("Journal is intact"), Owned(chain)])?;
    let unposted = books.unposted_lines();
    s.row(&[Text("Bank lines not in the books"), if unposted == 0 { Text("None") } else { Owned(format!("{unposted}: see Bank lines")) }])?;
    let bare = &books.undocumented;
    s.row(&[Text("Entries without a document"), if bare.is_empty() { Text("None") } else { Owned(format!("{}, {} in all: see Without a document", bare.len(), cents(bare.iter().map(|e| e.amount_cents).sum()))) }])?;
    let damaged = files.values().filter(|f| f.is_err()).count();
    if !files.is_empty() {
        s.row(&[Text("Files checked against fingerprints"), if damaged == 0 { Text("All match") } else { Owned(format!("{damaged} could not be included: see Documents")) }])?;
    }
    s.row += 1;
    s.label("Sheets")?;
    for (sheet, about) in SHEETS {
        s.row(&[TextTo(sheet, Some(Place(sheet, 1))), Text(about)])?;
    }
    s.row += 1;
    s.row(&[Text("Links"), Text("Blue numbers and names lead to the record on its own sheet. They stay right when you filter a sheet, not when you sort it.")])?;
    if !files.is_empty() {
        s.row(&[Empty, Text("File links open once the whole zip is extracted, with this workbook beside the Files folder.")])?;
    }

    // Journal: one row per line, everything repeated, so that it filters, pivots and imports.
    let columns = file_columns(books.entries.iter().map(|e| e.documents.iter().filter(|d| path_of(**d).is_some()).count()));
    let mut names: Vec<String> = ["Entry", "Date", "Payee", "Memo", "Account code", "Account", "Account type", ">Debit", ">Credit", "Line memo", "Document nos.", "Related entries", "Posted by", "Posted at (UTC)"].map(String::from).to_vec();
    names.extend(file_heads(columns));
    let mut widths = vec![7.0, 11.0, 24.0, 44.0, 9.0, 28.0, 11.0, 13.0, 13.0, 28.0, 14.0, 20.0, 18.0, 20.0];
    widths.resize(names.len(), 40.0);
    let mut s = Sheet::new(&mut book, &style, "Journal", &widths)?;
    s.head(&names)?;
    let kinds: HashMap<i64, &str> = books.accounts.iter().map(|a| (a.id, a.kind.as_str())).collect();
    for e in &books.entries {
        let why = places.decisions.get(&e.seq).map(|row| Place("Approvals", *row));
        for l in &e.lines {
            let mut cells = vec![
                NumberTo(e.seq, why),
                Date(&e.entry_date),
                places.vendor(&e.payee),
                Text(&e.memo),
                Text(&l.account_code),
                Text(&l.account_name),
                Owned(capital(kinds.get(&l.account_id).copied().unwrap_or(""))),
                if l.amount_cents >= 0 { Money(l.amount_cents) } else { Empty },
                if l.amount_cents < 0 { Money(-l.amount_cents) } else { Empty },
                Text(&l.memo),
                Owned(numbers(&e.documents)),
                Owned(relation(e)),
                Text(who(&e.posted_by_label)),
                Text(&e.posted_at),
            ];
            cells.extend(e.documents.iter().filter_map(|id| path_of(*id)).take(columns).map(file));
            s.row(&cells)?;
        }
    }
    s.table(names.len() as u16)?;

    // General ledger
    let mut s = Sheet::new(&mut book, &style, "General ledger", &[11.0, 7.0, 24.0, 50.0, 13.0, 13.0, 14.0])?;
    s.head(&["Date", "Entry", "Payee", "Memo", ">Debit", ">Credit", ">Balance"])?;
    s.sheet.set_freeze_panes(1, 0)?;
    s.sheet.set_repeat_rows(0, 0)?;
    let mut by_account: HashMap<i64, Vec<(&ExportEntry, i64, &str)>> = HashMap::new();
    for e in &books.entries {
        for l in &e.lines {
            by_account.entry(l.account_id).or_default().push((e, l.amount_cents, &l.memo));
        }
    }
    for opening in &books.opening {
        let lines = by_account.remove(&opening.account_id).unwrap_or_default();
        if lines.is_empty() && opening.balance_cents == 0 {
            continue;
        }
        places.ledger.insert(opening.code.clone(), s.row + 1);
        s.label(&format!("{} {}", opening.code, opening.name))?;
        let mut balance = opening.balance_cents;
        s.row(&[Empty, Empty, Empty, Text("Opening balance"), Empty, Empty, Money(balance)])?;
        for (e, amount, memo) in lines {
            balance += amount;
            s.row(&[
                Date(&e.entry_date),
                places.entry(e.seq),
                Text(&e.payee),
                Text(if memo.trim().is_empty() { &e.memo } else { memo }),
                if amount >= 0 { Money(amount) } else { Empty },
                if amount < 0 { Money(-amount) } else { Empty },
                Money(balance),
            ])?;
        }
        for column in 0..6 {
            s.sheet.write_with_format(s.row, column, if column == 3 { "Closing balance" } else { "" }, &style.total_label)?;
        }
        s.sheet.write_with_format(s.row, 6, dollars(balance), &style.total)?;
        s.row += 2;
    }

    // Trial balance
    let names = ["Code", "Account", "Type", ">Opening", ">Debits", ">Credits", ">Closing"];
    let mut s = Sheet::new(&mut book, &style, "Trial balance", &[9.0, 36.0, 12.0, 15.0, 15.0, 15.0, 15.0])?;
    s.head(&names)?;
    let closing: HashMap<i64, i64> = books.closing.iter().map(|r| (r.account_id, r.balance_cents)).collect();
    let mut moved: HashMap<i64, (i64, i64)> = HashMap::new();
    for l in books.entries.iter().flat_map(|e| &e.lines) {
        let of = moved.entry(l.account_id).or_default();
        of.0 += l.amount_cents.max(0);
        of.1 += -l.amount_cents.min(0);
    }
    for r in &books.opening {
        let (debit, credit) = moved.get(&r.account_id).copied().unwrap_or_default();
        let end = closing.get(&r.account_id).copied().unwrap_or(0);
        if (r.balance_cents, debit, credit, end) != (0, 0, 0, 0) {
            s.row(&[places.account(&r.code), Text(&r.name), Owned(capital(&r.kind)), Money(r.balance_cents), Money(debit), Money(credit), Money(end)])?;
        }
    }
    for column in 0..3 {
        s.sheet.write_with_format(s.row, column, if column == 1 { "Total" } else { "" }, &style.total_label)?;
    }
    s.sum(3, 1, books.opening.iter().map(|r| r.balance_cents).sum())?;
    s.sum(4, 1, debits)?;
    s.sum(5, 1, credits)?;
    s.sum(6, 1, books.closing.iter().map(|r| r.balance_cents).sum())?;
    s.row += 2;
    s.row(&[Text("Debit balances are positive, credit balances negative.")])?;
    s.sheet.set_freeze_panes(1, 0)?;

    // Statements
    let mut s = Sheet::new(&mut book, &style, "Profit and loss", &[10.0, 44.0, 16.0])?;
    s.sheet.set_portrait();
    s.sheet.write_with_format(0, 0, format!("Profit and loss, {period}"), &style.title)?;
    s.row = 2;
    section(&mut s, &places, "Income", &books.profit_and_loss.income)?;
    section(&mut s, &places, "Expenses", &books.profit_and_loss.expenses)?;
    s.sheet.write_with_format(s.row, 1, "Net income", &style.total_label)?;
    s.sheet.write_with_format(s.row, 2, dollars(books.profit_and_loss.net_income_cents), &style.total)?;

    let b = &books.balance_sheet;
    let mut s = Sheet::new(&mut book, &style, "Balance sheet", &[10.0, 44.0, 16.0])?;
    s.sheet.set_portrait();
    s.sheet.write_with_format(0, 0, format!("Balance sheet, {}", b.as_of), &style.title)?;
    s.row = 2;
    section(&mut s, &places, "Assets", &b.assets)?;
    section(&mut s, &places, "Liabilities", &b.liabilities)?;
    section(&mut s, &places, "Equity", &b.equity)?;
    s.sheet.write_with_format(s.row, 1, "Total liabilities and equity", &style.total_label)?;
    s.sheet.write_with_format(s.row, 2, dollars(b.liabilities_and_equity_cents), &style.total)?;

    // Bank lines
    let none = LineExtra::default();
    let extra = |id: i64| books.line_extras.get(&id).unwrap_or(&none);
    let columns = file_columns(books.bank_lines.iter().map(|(_, t)| extra(t.id).documents.iter().filter(|d| path_of(**d).is_some()).count()));
    let mut names: Vec<String> = ["Account", "Date", ">Amount", "Bank's description", "Statement details", "Payee", "Kind", "Status", "Entry", "Account booked to", "Kept out because", "Bank's own number", "Document nos."].map(String::from).to_vec();
    names.extend(file_heads(columns));
    let mut widths = vec![24.0, 11.0, 13.0, 50.0, 36.0, 24.0, 13.0, 14.0, 7.0, 34.0, 28.0, 30.0, 14.0];
    widths.resize(names.len(), 40.0);
    let mut s = Sheet::new(&mut book, &style, "Bank lines", &widths)?;
    s.head(&names)?;
    for (bank, t) in &books.bank_lines {
        let about = extra(t.id);
        let status = match t.status.as_str() {
            "uncategorized" => "Not in books",
            "pending" => "In review",
            "excluded" => "Kept out",
            _ => "In books",
        };
        let mut cells = vec![
            Text(bank),
            Date(&t.posted_date),
            Money(t.amount_cents),
            Text(&t.description),
            Text(t.details.as_deref().unwrap_or("")),
            places.vendor(&t.payee),
            Owned(about.kind.as_deref().map_or(String::new(), capital)),
            Text(status),
            t.entry_id.and_then(|id| books.entry_numbers.get(&id)).map_or(Empty, |seq| places.entry(*seq)),
            Text(t.category.as_deref().unwrap_or("")),
            Text(t.excluded_reason.as_deref().unwrap_or("")),
            Text(t.external_id.as_deref().unwrap_or("")),
            Owned(numbers(&about.documents)),
        ];
        cells.extend(about.documents.iter().filter_map(|id| path_of(*id)).take(columns).map(file));
        s.row(&cells)?;
    }
    s.table(names.len() as u16)?;

    // Statements held against the books
    let names = ["Account", "From", "To", ">Statement balance", ">Balance in books", "Result", ">Difference", "Note", "Recorded by", "Recorded at (UTC)", "Document no.", "Statement"];
    let mut s = Sheet::new(&mut book, &style, "Reconciliations", &[24.0, 11.0, 11.0, 18.0, 18.0, 16.0, 13.0, 50.0, 18.0, 20.0, 13.0, 40.0])?;
    s.head(&names)?;
    for r in &books.statements {
        s.row(&[
            Text(&r.bank_account),
            r.period_start.as_deref().map_or(Empty, Date),
            Date(&r.statement_date),
            Money(r.statement_cents),
            r.books_cents.map_or(Empty, Money),
            Text(match r.status.as_str() {
                "reconciled" => "Reconciled",
                "escalated" => "Needs the owner",
                _ => "Not finished",
            }),
            r.difference_cents.map_or(Empty, Money),
            Text(&r.note),
            Text(who(&r.recorded_by)),
            Text(&r.recorded_at),
            r.document_id.map_or(Empty, |id| places.document(id)),
            r.document_id.and_then(path_of).map_or(Empty, file),
        ])?;
    }
    s.table(names.len() as u16)?;

    // Documents
    let names = ["No.", "Date", "Vendor", "Kind", ">Amount", "File", "Supports entries", "Standing", "Period from", "Period to", "Original name", "Title", "Came from", "Source", "Added by", "Added at (UTC)", "SHA-256 fingerprint", "Problem"];
    let mut s = Sheet::new(&mut book, &style, "Documents", &[6.0, 11.0, 26.0, 16.0, 13.0, 50.0, 16.0, 22.0, 11.0, 11.0, 36.0, 36.0, 12.0, 36.0, 18.0, 20.0, 66.0, 30.0])?;
    s.head(&names)?;
    for d in &books.documents {
        let document = &d.document;
        let problem = files.get(&document.id).and_then(|f| f.as_ref().err());
        s.row(&[
            Number(document.id),
            document.document_date.as_deref().or(document.period_end.as_deref()).map_or(Empty, Date),
            places.vendor(&document.counterparty),
            Owned(capital(&document.kind)),
            document.amount_cents.map_or(Empty, Money),
            path_of(document.id).map_or(Empty, |path| File(path, path.trim_start_matches("Files/").to_string())),
            match d.entries.as_slice() {
                [one] => places.entry(*one),
                several => Owned(numbers(several)),
            },
            Text(standing(&document.state)),
            document.period_start.as_deref().map_or(Empty, Date),
            document.period_end.as_deref().map_or(Empty, Date),
            Text(&document.filename),
            Text(&document.title),
            Owned(capital(&document.source)),
            Text(&document.source_detail),
            Text(who(&document.added_by_label)),
            Text(&document.added_at),
            Text(&document.sha256),
            problem.map_or(Empty, |p| Text(p)),
        ])?;
    }
    s.table(names.len() as u16)?;

    // Attachments: a row for each record a document supports.
    let names = ["Document no.", "File", "Vendor", "Kind", "Attached to", "Entry", "Record's date", ">Record's amount", "Record", "Note", "Attached by", "Attached at (UTC)"];
    let mut s = Sheet::new(&mut book, &style, "Attachments", &[13.0, 50.0, 26.0, 16.0, 14.0, 7.0, 13.0, 16.0, 50.0, 50.0, 18.0, 20.0])?;
    s.head(&names)?;
    let documents: HashMap<i64, &skutrix_books_store::Document> = books.documents.iter().map(|d| (d.document.id, &d.document)).collect();
    let entries: HashMap<i64, &ExportEntry> = books.entries.iter().map(|e| (e.id, e)).collect();
    let lines: HashMap<i64, &skutrix_books_store::BankTransaction> = books.bank_lines.iter().map(|(_, t)| (t.id, t)).collect();
    for a in &books.attachments {
        let Some(document) = documents.get(&a.document_id) else { continue };
        let line = a.bank_transaction_id.and_then(|id| lines.get(&id));
        let entry = a.entry_id.or(line.and_then(|t| t.entry_id));
        let (on, date, amount, record) = match (line, a.entry_id.and_then(|id| entries.get(&id))) {
            (Some(t), _) => ("Bank line", Date(&t.posted_date), Money(t.amount_cents), Text(&t.description)),
            (None, Some(e)) => ("Entry", Date(&e.entry_date), Money(e.lines.iter().map(|l| l.amount_cents.max(0)).sum()), Text(&e.memo)),
            (None, None) => (if a.entry_id.is_some() { "Entry" } else { "Bank line" }, Empty, Empty, Text("Outside this period")),
        };
        s.row(&[
            places.document(a.document_id),
            path_of(a.document_id).map_or(Empty, file),
            places.vendor(&document.counterparty),
            Owned(capital(&document.kind)),
            TextTo(on, a.bank_transaction_id.and_then(|id| places.bank_lines.get(&id)).map(|row| Place("Bank lines", *row))),
            entry.and_then(|id| books.entry_numbers.get(&id)).map_or(Empty, |seq| places.entry(*seq)),
            date,
            amount,
            record,
            Text(&a.note),
            Text(who(&a.attached_by)),
            Text(&a.attached_at),
        ])?;
    }
    s.table(names.len() as u16)?;

    // Entries without a document, and those the owner has said need none.
    let names = ["Entry", "Date", "Memo", ">Amount", "Accounts", "Bank's description", "Not needed because"];
    let mut s = Sheet::new(&mut book, &style, "Without a document", &[7.0, 11.0, 50.0, 13.0, 34.0, 50.0, 40.0])?;
    s.head(&names)?;
    for m in &books.undocumented {
        s.row(&[places.entry(m.seq), Date(&m.entry_date), Text(&m.memo), Money(m.amount_cents), Text(&m.accounts), Text(m.bank_description.as_deref().unwrap_or("")), Empty])?;
    }
    for e in books.entries.iter().filter(|e| e.documents.is_empty()) {
        if let Some(why) = &e.waiver {
            s.row(&[places.entry(e.seq), Date(&e.entry_date), Text(&e.memo), Money(e.lines.iter().map(|l| l.amount_cents.max(0)).sum()), Empty, Empty, Text(why)])?;
        }
    }
    s.table(names.len() as u16)?;

    // Why each entry was booked, and who decided it.
    let names = ["Entry", "Date", "Memo", ">Amount", "Reason", "Question asked", "Reviewer's note or answer", "Proposed by", "Proposed at (UTC)", "Approved by", "Approved at (UTC)"];
    let mut s = Sheet::new(&mut book, &style, "Approvals", &[7.0, 11.0, 44.0, 13.0, 80.0, 40.0, 50.0, 18.0, 20.0, 18.0, 20.0])?;
    s.head(&names)?;
    for e in &books.entries {
        let Some(d) = &e.decision else { continue };
        s.row(&[
            places.entry(e.seq),
            Date(&e.entry_date),
            Text(&e.memo),
            Money(e.lines.iter().map(|l| l.amount_cents.max(0)).sum()),
            Text(&d.reason),
            Text(d.question.as_deref().unwrap_or("")),
            Text(d.note.as_deref().unwrap_or("")),
            Text(who(&d.proposed_by)),
            Text(&d.proposed_at),
            Text(who(&d.approved_by)),
            Text(d.approved_at.as_deref().unwrap_or("")),
        ])?;
    }
    s.table(names.len() as u16)?;

    // Chart of accounts
    let account_name = |id: i64| books.accounts.iter().find(|a| a.id == id).map_or(String::new(), |a| format!("{} {}", a.code, a.name));
    let names = ["Code", "Account", "Type", ">Closing balance", "In use"];
    let mut s = Sheet::new(&mut book, &style, "Accounts", &[9.0, 40.0, 14.0, 16.0, 9.0])?;
    s.head(&names)?;
    for a in &books.accounts {
        s.row(&[places.account(&a.code), Text(&a.name), Owned(match a.subtype.as_deref() {
            Some("bank") => "Bank".into(),
            Some("credit_card") => "Credit card".into(),
            _ => capital(&a.kind),
        }), Money(closing.get(&a.id).copied().unwrap_or(0)), Text(if a.is_active { "Yes" } else { "No" })])?;
    }
    s.table(names.len() as u16)?;

    // Where the bank lines come from
    let names = ["Name", "Kind", "Institution", "Account in the books", ">Closing balance", "Lines", "First line", "Last line", "Connected", "Last synced (UTC)", "Books activity from", "Books its lines to", "Options"];
    let mut s = Sheet::new(&mut book, &style, "Banks and platforms", &[26.0, 22.0, 24.0, 32.0, 16.0, 8.0, 11.0, 11.0, 11.0, 20.0, 18.0, 70.0, 24.0])?;
    s.head(&names)?;
    for b in &books.banks {
        let account = books.accounts.iter().find(|a| a.id == b.account.ledger_account_id);
        let kind = match skutrix_books_core::Feed::parse(&b.account.feed).and_then(skutrix_books_core::platforms::platform) {
            Some(platform) => format!("Platform: {}", platform.name),
            None if account.and_then(|a| a.subtype.as_deref()) == Some("credit_card") => "Credit card".into(),
            None => "Bank account".into(),
        };
        s.row(&[
            Text(&b.account.name),
            Owned(kind),
            Text(&b.account.institution),
            Owned(account_name(b.account.ledger_account_id)),
            Money(closing.get(&b.account.ledger_account_id).copied().unwrap_or(0)),
            Number(b.lines),
            b.first_line.as_deref().map_or(Empty, Date),
            b.last_line.as_deref().map_or(Empty, Date),
            Text(if b.account.connected { "Yes" } else { "No" }),
            Text(b.last_synced.as_deref().unwrap_or("")),
            b.start_date.as_deref().map_or(Empty, Date),
            Owned(b.roles.iter().map(|(role, id)| format!("{}: {}", capital(role), account_name(*id))).collect::<Vec<_>>().join("; ")),
            Owned(b.options.iter().map(|(key, value)| format!("{}: {value}", capital(key))).collect::<Vec<_>>().join("; ")),
        ])?;
    }
    s.table(names.len() as u16)?;

    // Vendors, with all they were ever paid, as the app shows it.
    let names = ["Vendor", "Also called", "Website", "Usual account", "Entries, all dates", ">Paid, all dates", "Last paid", "Missing documents", "How documents are fetched"];
    let mut s = Sheet::new(&mut book, &style, "Vendors", &[28.0, 40.0, 32.0, 30.0, 17.0, 16.0, 11.0, 18.0, 80.0])?;
    s.head(&names)?;
    for v in &books.vendors {
        s.row(&[
            Text(&v.name),
            Owned(v.names.join("; ")),
            Text(&v.website),
            Owned(v.account_id.map_or(String::new(), account_name)),
            Number(v.entries),
            Money(v.spent_cents),
            v.last_date.as_deref().map_or(Empty, Date),
            Number(v.missing),
            Text(&v.instructions),
        ])?;
    }
    s.table(names.len() as u16)?;

    // Rules
    let names = ["Words in the bank's description", "Booked to", "Memo", "In use", "Entries booked", "Since (UTC)"];
    let mut s = Sheet::new(&mut book, &style, "Rules", &[40.0, 34.0, 40.0, 9.0, 14.0, 20.0])?;
    s.head(&names)?;
    for r in &books.rules {
        s.row(&[Text(&r.pattern), Owned(account_name(r.account_id)), Text(&r.memo), Text(if r.is_active { "Yes" } else { "No" }), Number(r.booked), Text(&r.created_at)])?;
    }
    s.table(names.len() as u16)?;

    book.save_to_buffer()
}

#[cfg(test)]
mod tests {
    use super::*;
    use skutrix_books_store::JournalLine;

    fn entry(seq: i64, lines: usize) -> ExportEntry {
        let line = |n: usize| JournalLine {
            entry_id: seq,
            line_no: n as i64 + 1,
            account_id: 1,
            account_code: "6000".into(),
            account_name: "Hosting".into(),
            amount_cents: if n.is_multiple_of(2) { 123_405 } else { -123_405 },
            memo: String::new(),
        };
        ExportEntry {
            id: seq,
            seq,
            entry_date: "2026-03-09".into(),
            memo: "=HYPERLINK(\"x\")".into(),
            payee: "Hostco, Inc.".into(),
            set_payee: None,
            document_payee: None,
            bank_text: None,
            reverses: None,
            reversed_by: None,
            corrects: None,
            corrected_by: None,
            posted_at: String::new(),
            posted_by_label: String::new(),
            waiver: None,
            lines: (0..lines).map(line).collect(),
            documents: Vec::new(),
            decision: None,
        }
    }

    #[test]
    fn quickbooks_rows_have_its_columns_and_no_formulas() {
        let parts = quickbooks(&[entry(7, 2)]);
        let text = String::from_utf8(parts[0].clone()).unwrap();
        assert_eq!(
            text,
            "Journal No.,Journal Date,Account Name,Debits,Credits,Description,Name\n\
             7,03/09/2026,Hosting,1234.05,,\" =HYPERLINK(\"\"x\"\")\",\"Hostco, Inc.\"\n\
             7,03/09/2026,Hosting,,1234.05,\" =HYPERLINK(\"\"x\"\")\",\"Hostco, Inc.\"\n"
        );
    }

    #[test]
    fn quickbooks_files_stay_under_its_limit_with_entries_whole() {
        let entries: Vec<ExportEntry> = (1..=700).map(|n| entry(n, 3)).collect();
        let parts: Vec<String> = quickbooks(&entries).into_iter().map(|p| String::from_utf8(p).unwrap()).collect();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.lines().count() < 1000));
        let rows: Vec<&str> = parts.iter().flat_map(|p| p.lines().skip(1)).collect();
        assert_eq!(rows.len(), 2100);
        for part in &parts {
            assert_eq!((part.lines().count() - 1) % 3, 0);
        }
        assert!(quickbooks(&[]).is_empty());
    }
}
