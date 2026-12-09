use std::path::Path;

pub fn extract_text(path: &Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "txt" | "md" | "markdown" | "csv" | "json" | "log" | "toml" | "yaml" | "yml" | "rs"
        | "py" | "js" | "ts" | "html" | "css" => std::fs::read_to_string(path).unwrap_or_default(),
        "pdf" => extract_pdf(path),
        "docx" => extract_docx(path),
        "png" | "jpg" | "jpeg" | "tiff" | "tif" | "bmp" | "webp" => ocr_image(path),
        _ => String::new(),
    }
}

fn extract_pdf(path: &Path) -> String {
    match lopdf::Document::load(path) {
        Ok(doc) => {
            let pages = doc.get_pages();
            let mut out = String::new();
            for (i, _) in pages.iter().enumerate() {
                if let Ok(text) = doc.extract_text(&[i as u32 + 1]) {
                    out.push_str(&text);
                    out.push('\n');
                }
            }
            out
        }
        Err(e) => {
            log::debug!("pdf text extraction failed for {}: {e}", path.display());
            String::new()
        }
    }
}

fn extract_docx(path: &Path) -> String {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return String::new(),
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(a) => a,
        Err(_) => return String::new(),
    };
    let mut doc = match archive.by_name("word/document.xml") {
        Ok(d) => d,
        Err(_) => return String::new(),
    };
    let mut bytes = Vec::new();
    if std::io::Read::read_to_end(&mut doc, &mut bytes).is_err() {
        return String::new();
    }
    let xml = String::from_utf8_lossy(&bytes);
    extract_xml_text(&xml)
}

pub fn extract_xml_text(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<w:t") {
        let after_open = match rest[start..].find('>') {
            Some(i) => start + i + 1,
            None => break,
        };
        let close = match rest[after_open..].find("</w:t>") {
            Some(i) => after_open + i,
            None => break,
        };
        out.push_str(&rest[after_open..close]);
        rest = &rest[close + 6..];
    }
    out.replace("</w:p>", "\n")
}

fn ocr_image(path: &Path) -> String {
    let Some(tesseract) = which::which("tesseract").ok() else {
        log::debug!(
            "tesseract not installed; skipping OCR for {}",
            path.display()
        );
        return String::new();
    };
    match std::process::Command::new(tesseract)
        .arg(path)
        .arg("stdout")
        .arg("-l")
        .arg("eng")
        .output()
    {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        Ok(out) => {
            log::debug!("tesseract failed: {}", String::from_utf8_lossy(&out.stderr));
            String::new()
        }
        Err(e) => {
            log::debug!("tesseract spawn failed: {e}");
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn plain_text_extracts_directly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        std::fs::write(&path, "# Notes\n\nSome **bold** words").unwrap();
        let text = extract_text(&path);
        assert!(text.contains("Notes"));
        assert!(text.contains("bold"));
    }

    #[test]
    fn unsupported_extension_returns_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("blob.bin");
        std::fs::write(&path, b"\x00\x01\x02").unwrap();
        assert_eq!(extract_text(&path), "");
    }

    #[test]
    fn missing_file_returns_empty() {
        assert_eq!(extract_text(Path::new("/definitely/missing.pdf")), "");
    }

    #[test]
    fn docx_xml_text_extraction() {
        let xml = r#"<?xml version="1.0"?><w:document><w:body>
            <w:p><w:r><w:t>Hello</w:t></w:r><w:r><w:t xml:space="preserve"> world</w:t></w:r></w:p>
            <w:p><w:r><w:t>Second paragraph</w:t></w:r></w:p>
        </w:body></w:document>"#;
        let text = extract_xml_text(xml);
        assert!(text.contains("Hello world"), "{text}");
        assert!(text.contains("Second paragraph"), "{text}");
    }

    #[test]
    fn docx_roundtrip_through_zip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.docx");
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let xml = r#"<?xml version="1.0"?><w:document><w:body><w:p><w:r><w:t>Invoice total 123</w:t></w:r></w:p></w:body></w:document>"#;
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
        zip.finish().unwrap();

        let text = extract_text(&path);
        assert!(text.contains("Invoice total 123"), "{text}");
    }
}
