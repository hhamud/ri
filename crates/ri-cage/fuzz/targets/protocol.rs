use ri_cage::client::timeout_for;
use ri_cage::protocol::{Request, Response};

pub fn protocol(data: &[u8]) {
    if let Ok(req) = serde_json::from_slice::<Request>(data) {
        let _ = timeout_for(&req);
        if let Ok(s) = serde_json::to_string(&req) {
            let _ = serde_json::from_str::<Request>(&s);
        }
    }
    if let Ok(resp) = serde_json::from_slice::<Response>(data) {
        if let Ok(s) = serde_json::to_string(&resp) {
            let _ = serde_json::from_str::<Response>(&s);
        }
    }
}
