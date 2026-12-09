use ri_server::workspaces::documents::{extract_text, extract_xml_text};
use ri_server::workspaces::search::fts_query_string;
use std::io::Write;

pub fn workspace_parsers(data: &[u8]) {
    let s = String::from_utf8_lossy(data);
    let _ = extract_xml_text(&s);

    let dir = tempfile::tempdir().unwrap();
    let ext = match data.first().unwrap_or(&0) % 6 {
        0 => "txt",
        1 => "md",
        2 => "pdf",
        3 => "docx",
        4 => "png",
        _ => "bin",
    };
    let path = dir.path().join(format!("fuzz.{ext}"));
    {
        let mut f = std::fs::File::create(&path).unwrap();
        let _ = f.write_all(data);
    }
    let _ = extract_text(&path);

    let _ = fts_query_string(&s);

    let _ = serde_json::from_slice::<ri_sdk::protocol::ClientMessage>(data);
    let _ = serde_json::from_slice::<ri_sdk::protocol::ServerMessage>(data);
}
