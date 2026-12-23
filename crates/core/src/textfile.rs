//! Gets the text out of a report file as services hand it out: plain, in UTF-16, gzipped, or in a zip.

use std::io::Read;

use crate::{invalid, CoreError, CoreResult};

/// The most text taken from one file, against a small file that unpacks to an enormous one.
const MAX_TEXT: u64 = 200 * 1024 * 1024;

fn all(reader: impl Read) -> CoreResult<Vec<u8>> {
    let mut out = Vec::new();
    reader.take(MAX_TEXT + 1).read_to_end(&mut out).map_err(|e| CoreError::Invalid(format!("the file could not be unpacked: {e}")))?;
    if out.len() as u64 > MAX_TEXT {
        return invalid("the file is too large to read");
    }
    Ok(out)
}

pub fn text_of(bytes: &[u8]) -> CoreResult<String> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return text_of(&all(flate2::read::GzDecoder::new(bytes))?);
    }
    if bytes.starts_with(b"PK\x03\x04") {
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| CoreError::Invalid(format!("the zip file could not be read: {e}")))?;
        let tables: Vec<String> = archive.file_names().filter_map(|n| n.ok()).map(|n| n.into_owned()).filter(|n| [".csv", ".txt", ".tsv"].iter().any(|end| n.to_lowercase().ends_with(end))).collect();
        let [only] = tables.as_slice() else {
            return invalid(format!("the zip file should hold one report, but holds {}", tables.len()));
        };
        let file = archive.by_name(only).map_err(|e| CoreError::Invalid(format!("the zip file could not be read: {e}")))?;
        return text_of(&all(file)?);
    }
    let wide = |big: bool| {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|&c| if big { u16::from_be_bytes(c) } else { u16::from_le_bytes(c) }).collect();
        String::from_utf16_lossy(&units)
    };
    Ok(match bytes {
        [0xff, 0xfe, ..] => wide(false),
        [0xfe, 0xff, ..] => wide(true),
        _ => String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes)).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn the_same_text_comes_out_however_it_was_packed() {
        let text = "Name,Amount\nCafé,5.00\n";
        let wide: Vec<u8> = [0xff, 0xfe].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(text.as_bytes()).unwrap();
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file("report.csv", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(&wide).unwrap();
        for packed in [text.as_bytes().to_vec(), wide, gz.finish().unwrap(), zip.finish().unwrap().into_inner()] {
            assert_eq!(text_of(&packed).unwrap(), text);
        }
        assert!(text_of(b"PK\x03\x04broken").is_err());
    }
}
