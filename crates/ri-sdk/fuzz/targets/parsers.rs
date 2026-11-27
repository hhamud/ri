use ri_sdk::config::{ThinkingLevel, ToolOperation};

pub fn parsers(data: &[u8]) {
    let s = String::from_utf8_lossy(data);
    let _ = ToolOperation::from_tool_name(&s);
    let _ = ThinkingLevel::parse(&s);
    let padded = format!("  {s}  ");
    let _ = ToolOperation::from_tool_name(&padded);
    let upper = s.to_uppercase();
    let _ = ThinkingLevel::parse(&upper);
}
