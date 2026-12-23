//! Where a document is filed: `<company>/<year>/<month>/<vendor>/<date> <amount> <original name>`,
//! so that a person can find it without the app. The same layout is used for kept files and for exports.

use chrono::{Datelike, NaiveDate};

const FOLDER_CHARS: usize = 60;
const NAME_CHARS: usize = 100;

/// What decides a document's place.
#[derive(Debug, Clone, Default)]
pub struct Filing<'a> {
    pub date: Option<NaiveDate>,
    pub vendor: &'a str,
    pub amount_cents: Option<i64>,
    pub filename: &'a str,
}

/// Names Windows keeps for devices, with or without an extension.
fn reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()))
}

/// Text made safe as one file or folder name on Windows, macOS and Linux. Never empty, never a path.
pub fn safe_name(text: &str, max: usize, fallback: &str) -> String {
    let plain: String = text.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c }).collect();
    let words = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = words.chars().take(max).collect();
    // Windows drops trailing dots and spaces; a leading dot would hide the file elsewhere.
    let name = cut.trim_matches(|c: char| c == '.' || c == ' ');
    match name {
        "" => fallback.to_string(),
        name if reserved(name) => format!("_{name}"),
        name => name.to_string(),
    }
}

/// The original file name, shortened if need be without losing its extension.
fn safe_filename(filename: &str) -> String {
    let (stem, extension) = match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && (1..=8).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) => (stem, format!(".{ext}")),
        _ => (filename, String::new()),
    };
    format!("{}{extension}", safe_name(stem, NAME_CHARS - extension.len(), "document"))
}

/// The folder a company's documents are under.
pub fn company_folder(company: &str) -> String {
    safe_name(company, FOLDER_CHARS, "Company")
}

/// The place within the company's folder, with `/` between its parts.
pub fn place(filing: &Filing) -> String {
    let vendor = safe_name(filing.vendor, FOLDER_CHARS, "Unknown vendor");
    let folder = match filing.date {
        Some(date) => format!("{:04}/{:02}/{vendor}", date.year(), date.month()),
        None => format!("Undated/{vendor}"),
    };
    let mut name = String::new();
    if let Some(date) = filing.date {
        name.push_str(&format!("{date} "));
    }
    if let Some(cents) = filing.amount_cents.filter(|c| *c != 0) {
        name.push_str(&format!("{}{}.{:02} ", if cents < 0 { "-" } else { "" }, cents.abs() / 100, cents.abs() % 100));
    }
    format!("{folder}/{name}{}", safe_filename(filing.filename))
}

/// The same place marked with a number, for when another document already has it.
pub fn numbered(place: &str, number: i64) -> String {
    let name_at = place.rfind('/').map_or(0, |i| i + 1);
    match place[name_at..].rfind('.').filter(|i| *i > 0) {
        Some(dot) => format!("{} (#{number}){}", &place[..name_at + dot], &place[name_at + dot..]),
        None => format!("{place} (#{number})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filing<'a>(vendor: &'a str, filename: &'a str) -> Filing<'a> {
        Filing { date: NaiveDate::from_ymd_opt(2026, 3, 9), vendor, amount_cents: Some(120_005), filename }
    }

    #[test]
    fn files_go_by_year_month_and_vendor() {
        assert_eq!(place(&filing("Hostco, Inc.", "INV-8.pdf")), "2026/03/Hostco, Inc/2026-03-09 1200.05 INV-8.pdf");
        assert_eq!(place(&Filing { vendor: "", filename: "scan", ..Default::default() }), "Undated/Unknown vendor/scan");
    }

    #[test]
    fn nothing_in_a_name_can_leave_the_folder() {
        for hostile in ["../../etc", "..", "a/../../b", "C:\\Windows\\x", "\\\\server\\share", "...", " ", "x\u{0}y"] {
            let path = place(&filing(hostile, hostile));
            let parts: Vec<&str> = path.split('/').collect();
            assert_eq!(parts.len(), 4, "{path}");
            assert!(parts.iter().all(|p| !p.is_empty() && *p != ".." && !p.contains(['\\', ':']) && !p.ends_with([' ', '.'])), "{path}");
        }
        assert_eq!(safe_name("con.txt", 60, "x"), "_con.txt");
        assert_eq!(safe_name("COM1", 60, "x"), "_COM1");
        assert_eq!(safe_name("Command", 60, "x"), "Command");
    }

    #[test]
    fn long_names_keep_their_extension() {
        let path = place(&filing(&"v".repeat(300), &format!("{}.pdf", "ф".repeat(300))));
        assert!(path.ends_with(".pdf") && path.chars().count() < 200, "{path}");
    }

    #[test]
    fn a_taken_place_is_numbered_before_the_extension() {
        assert_eq!(numbered("2026/03/V. Co/a.pdf", 7), "2026/03/V. Co/a (#7).pdf");
        assert_eq!(numbered("2026/03/V. Co/scan", 7), "2026/03/V. Co/scan (#7)");
    }
}
