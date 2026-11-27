use ri_cage::policy::{canonical_path, is_within};

pub fn paths(data: &[u8]) {
    let mut parts = data.split(|b| *b == 0xff);
    let a: String = String::from_utf8_lossy(parts.next().unwrap_or(b"")).into_owned();
    let b: String = String::from_utf8_lossy(parts.next().unwrap_or(b"")).into_owned();
    let _ = is_within(&a, &b);
    let _ = canonical_path(&a);
    let _ = canonical_path(&b);
    let ca = canonical_path(&a);
    let cb = canonical_path(&b);
    let _ = is_within(&ca, &cb);
    let _ = is_within(&cb, &ca);
    for sep in ['\0', '\u{0}', '\t', ' '] {
        let _ = canonical_path(&format!("{a}{sep}{b}"));
    }
}
