use ri_cage::policy::grant::validate_manifest;
use ri_cage::policy::merge::merge_policies;
use ri_cage::policy::schema::{SessionPolicyDoc, ToolManifest};

pub fn grant(data: &[u8]) {
    if let Ok((session, manifest)) = serde_json::from_slice::<(SessionPolicyDoc, ToolManifest)>(data) {
        let _ = validate_manifest(&session, &manifest);
    }
    if let Some((session, manifest)) = std::str::from_utf8(data)
        .ok()
        .and_then(|s| toml::from_str::<(SessionPolicyDoc, ToolManifest)>(s).ok())
    {
        let merged = merge_policies(std::slice::from_ref(&session));
        let _ = validate_manifest(&merged, &manifest);
        let _ = validate_manifest(&session, &manifest);
    }
}
