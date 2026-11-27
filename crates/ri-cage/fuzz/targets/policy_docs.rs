use ri_cage::policy::compile::compile_session;
use ri_cage::policy::merge::merge_policies;
use ri_cage::policy::schema::SessionPolicyDoc;

pub fn policy_docs(data: &[u8]) {
    if let Some(doc) = std::str::from_utf8(data)
        .ok()
        .and_then(|s| toml::from_str::<SessionPolicyDoc>(s).ok())
    {
        let _ = compile_session(&doc, 0);
        let _ = compile_session(&doc, 1);
        let _ = compile_session(&doc, u64::MAX);
    }
    if let Ok(doc) = serde_json::from_slice::<SessionPolicyDoc>(data) {
        let _ = compile_session(&doc, 2);
    }
    if let Ok(docs) = serde_json::from_slice::<Vec<SessionPolicyDoc>>(data) {
        let merged = merge_policies(&docs);
        let _ = compile_session(&merged, 3);
    }
}
