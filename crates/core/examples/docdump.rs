//! Development aid: prints the text read from each file given, as the app would read it.
//! `cargo run -p skutrix-books-core --example docdump -- <file>...`
fn main() {
    for path in std::env::args().skip(1) {
        let bytes = std::fs::read(&path).expect("file can be read");
        let kind = skutrix_books_core::doctext::media_type(&bytes);
        println!("===== {path} ({kind:?}, {} bytes)", bytes.len());
        match kind.ok().and_then(|k| skutrix_books_core::doctext::extract_text(k, &bytes)) {
            Some(text) => println!("{text}"),
            None => println!("(no text)"),
        }
    }
}
