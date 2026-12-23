//! Development aid: prints what the rules read from each file given.
//! `cargo run -p skutrix-books-core --example docfacts -- "<own company name>" <file>...`
fn main() {
    let mut args = std::env::args().skip(1);
    let own = args.next().expect("the company's name comes first");
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
    for path in args {
        let bytes = std::fs::read(&path).expect("file can be read");
        let text = skutrix_books_core::doctext::media_type(&bytes).ok().and_then(|k| skutrix_books_core::doctext::extract_text(k, &bytes));
        let r = skutrix_books_core::docfacts::read(text.as_deref(), &own, today);
        let name = std::path::Path::new(&path).file_name().unwrap().to_string_lossy().into_owned();
        println!(
            "{:<44.44} {:<8?} {:<17} {:<26.26} {:<10} {:>9} amounts={} dates={}",
            name,
            r.financial,
            r.kind.as_str(),
            r.counterparty.unwrap_or_default(),
            r.document_date.map(|d| d.to_string()).unwrap_or_default(),
            r.total_cents.map(|c| format!("{:.2}", c as f64 / 100.0)).unwrap_or_default(),
            r.facts.amounts.len(),
            r.facts.dates.len()
        );
    }
}
