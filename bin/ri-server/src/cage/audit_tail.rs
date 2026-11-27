//! Audit feed: tails ripd's per-cgroup JSONL audit files and forwards
//! ri-cage denial events to connected WebSocket clients as
//! `ServerMessage::CageAuditEvent`.

use ri_sdk::protocol::ServerMessage;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, RwLock};

type Subscribers = Arc<RwLock<HashMap<String, Vec<mpsc::UnboundedSender<ServerMessage>>>>>;

/// Start the audit tail task. Polls `audit_dir` for new JSONL bytes and
/// routes events to the subscribers of the owning session. Events without a
/// session attribution are broadcast to every connected client (they are
/// interesting to the audit view regardless of origin).
pub fn start_audit_tail(subscribers: Subscribers, audit_dir: PathBuf) {
    tokio::spawn(async move {
        log::info!("ri-cage audit tail started dir={}", audit_dir.display());
        let mut offsets: HashMap<PathBuf, u64> = HashMap::new();
        loop {
            match std::fs::read_dir(&audit_dir) {
                Ok(entries) => {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                            continue;
                        }
                        let next = offsets.get(&path).copied().unwrap_or(0);
                        // Skip unchanged files before opening them (saves
                        // open/fstat/close syscalls every 500ms on idle logs).
                        // File was rotated/truncated (shorter than our
                        // offset) — restart from 0. read_from returns the
                        // offset it consumed from, so use the EFFECTIVE
                        // offset here (a stale `next` would clobber the
                        // reset on the insert below).
                        let effective = match std::fs::metadata(&path) {
                            Ok(meta) if meta.len() == next => continue,
                            Ok(meta) if meta.len() < next => 0,
                            Ok(_) => next,
                            Err(_) => continue,
                        };
                        match read_from(&path, effective) {
                            Ok((events, new_offset)) => {
                                offsets.insert(path, new_offset);
                                for event in events {
                                    route_event(&subscribers, event).await;
                                }
                            }
                            Err(_) => {
                                // Transient (file being written); retry next tick.
                            }
                        }
                    }
                }
                Err(e) => log::debug!("ri-cage audit dir unreadable: {e}"),
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
}

/// Read JSONL lines from `offset`, returning parsed events and the new offset.
pub(super) fn read_from(path: &PathBuf, offset: u64) -> std::io::Result<(Vec<ServerMessage>, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    if len <= offset {
        return Ok((Vec::new(), offset));
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::with_capacity((len - offset) as usize);
    file.take(len - offset).read_to_end(&mut buf)?;
    let new_offset = len;

    let mut events = Vec::new();
    for line in buf.split(|b| *b == b'\n') {
        let line = String::from_utf8_lossy(line);
        #[derive(serde::Deserialize)]
        struct AuditLine {
            hook: String,
            #[serde(default)]
            session_id: Option<String>,
            #[serde(default = "default_denied")]
            denied: bool,
            #[serde(default)]
            path: String,
            #[serde(default)]
            pid: u32,
            #[serde(default)]
            ts: Option<String>,
            #[serde(default)]
            tool: Option<String>,
        }
        fn default_denied() -> bool {
            true
        }
        let Ok(value) = serde_json::from_str::<AuditLine>(&line) else {
            continue;
        };
        events.push(ServerMessage::CageAuditEvent {
            session_id: value.session_id,
            hook: value.hook,
            denied: value.denied,
            path: value.path,
            pid: value.pid,
            ts: value.ts,
            tool: value.tool,
        });
    }
    Ok((events, new_offset))
}

async fn route_event(subscribers: &Subscribers, event: ServerMessage) {
    let session_id = match &event {
        ServerMessage::CageAuditEvent { session_id, .. } => session_id.clone(),
        _ => None,
    };
    let subs = subscribers.read().await;
    match &session_id {
        Some(sid) => {
            if let Some(txs) = subs.get(sid) {
                for tx in txs {
                    let _ = tx.send(event.clone());
                }
            }
        }
        None => {
            // Unattributed event: broadcast so the audit view sees it.
            for txs in subs.values() {
                for tx in txs {
                    let _ = tx.send(event.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parses_jsonl_and_tracks_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("123.jsonl");
        {
            let mut f = std::fs::File::create(&file).unwrap();
            writeln!(
                f,
                r#"{{"ts":"t1","hook":"file_open","cgroup_id":1,"session_id":"sess-a","pid":42,"denied":true,"path":"/etc/shadow"}}"#
            )
            .unwrap();
        }
        let (events, offset) = read_from(&file, 0).unwrap();
        assert_eq!(events.len(), 1);
        assert!(offset > 0);
        match &events[0] {
            ServerMessage::CageAuditEvent {
                session_id,
                hook,
                denied,
                path,
                pid,
                ..
            } => {
                assert_eq!(session_id.as_deref(), Some("sess-a"));
                assert_eq!(hook, "file_open");
                assert!(*denied);
                assert_eq!(path, "/etc/shadow");
                assert_eq!(*pid, 42);
            }
            _ => panic!("wrong variant"),
        }
        // No new bytes → no events, offset unchanged.
        let (events, offset2) = read_from(&file, offset).unwrap();
        assert!(events.is_empty());
        assert_eq!(offset2, offset);
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;
    use ri_sdk::protocol::ServerMessage;

    fn event(session: Option<&str>) -> ServerMessage {
        ServerMessage::CageAuditEvent {
            session_id: session.map(String::from),
            hook: "file_open".into(),
            denied: true,
            path: "/etc/shadow".into(),
            pid: 42,
            ts: None,
            tool: None,
        }
    }

    fn chan() -> (
        mpsc::UnboundedSender<ServerMessage>,
        mpsc::UnboundedReceiver<ServerMessage>,
    ) {
        mpsc::unbounded_channel()
    }

    #[tokio::test]
    async fn route_event_targets_the_owning_session_only() {
        let (tx_a, mut rx_a) = chan();
        let (tx_b, mut rx_b) = chan();
        let subs: Subscribers = Arc::new(RwLock::new(HashMap::from([
            ("sess-a".to_string(), vec![tx_a]),
            ("sess-b".to_string(), vec![tx_b]),
        ])));
        route_event(&subs, event(Some("sess-a"))).await;
        assert!(rx_a.try_recv().is_ok(), "owner session must receive");
        assert!(rx_b.try_recv().is_err(), "other session must not receive");
    }

    #[tokio::test]
    async fn route_event_broadcasts_unattributed_events() {
        let (tx_a, mut rx_a) = chan();
        let (tx_b, mut rx_b) = chan();
        let subs: Subscribers = Arc::new(RwLock::new(HashMap::from([
            ("sess-a".to_string(), vec![tx_a]),
            ("sess-b".to_string(), vec![tx_b]),
        ])));
        route_event(&subs, event(None)).await;
        assert!(rx_a.try_recv().is_ok(), "unattributed must broadcast to a");
        assert!(rx_b.try_recv().is_ok(), "unattributed must broadcast to b");
    }

    #[tokio::test]
    async fn audit_tail_forwards_new_events_and_handles_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = chan();
        let subs: Subscribers = Arc::new(RwLock::new(HashMap::from([(
            "sess-a".to_string(),
            vec![tx],
        )])));
        start_audit_tail(subs, dir.path().to_path_buf());

        // First event — padded so the replacement below is strictly
        // shorter (the tail detects rotation by the file shrinking).
        let file = dir.path().join("123.jsonl");
        std::fs::write(
            &file,
            format!(
                "{{\"ts\":\"t1\",\"hook\":\"file_open\",\"cgroup_id\":1,\"session_id\":\"sess-a\",\"pid\":1,\"denied\":true,\"path\":\"/a\",\"pad\":\"{}\"}}\n",
                "x".repeat(200)
            ),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut first = None;
        while first.is_none() && std::time::Instant::now() < deadline {
            first = rx.try_recv().ok();
            if first.is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
        match first.expect("first event forwarded") {
            ServerMessage::CageAuditEvent { path, .. } => assert_eq!(path, "/a"),
            other => panic!("unexpected message: {other:?}"),
        }

        // Truncate (rotation) + rewrite: the tail must reset its offset and
        // deliver the new event.
        std::fs::write(
            &file,
            "{\"ts\":\"t2\",\"hook\":\"task_kill\",\"cgroup_id\":1,\"session_id\":\"sess-a\",\"pid\":2,\"denied\":true,\"path\":\"/b\"}\n",
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut second = None;
        while std::time::Instant::now() < deadline {
            match rx.try_recv() {
                Ok(ServerMessage::CageAuditEvent { path: p, .. }) => {
                    second = Some(p);
                    break;
                }
                _ => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            }
        }
        assert_eq!(
            second.as_deref(),
            Some("/b"),
            "rotated file must be re-read from 0"
        );
    }

    /// Seeded fuzz: read_from over hostile JSONL bytes never panics,
    /// always reports the full-file offset, and only emits events for
    /// well-formed records.
    #[test]
    fn fuzz_audit_tail_hostile_jsonl() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                self.0 = x;
                x.wrapping_mul(0x2545F4914F6CDD1D)
            }
            fn below(&mut self, n: u64) -> u64 {
                self.next() % n
            }
        }
        let iters: u64 = std::env::var("RI_FUZZ_ITERS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5_000);
        let mut rng = Rng(0xFEED_FACE);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.jsonl");
        for i in 0..iters {
            // Random bytes, sometimes a valid record, sometimes truncated.
            let mut bytes: Vec<u8> = Vec::new();
            let chunks = rng.below(6);
            for _ in 0..chunks {
                let len = rng.below(96) as usize;
                bytes.extend((0..len).map(|_| rng.below(256) as u8));
                bytes.push(b'\n');
            }
            if rng.below(2) == 0 {
                let record = format!(
                    "{{\"ts\":\"t{i}\"}},\"hook\":\"file_open\",\"session_id\":\"s\",\"path\":\"p\",\"pid\":1,\"denied\":true}}\n"
                );
                bytes.extend(record.bytes());
            }
            std::fs::write(&path, &bytes).unwrap();
            let (events, offset) = std::panic::catch_unwind(|| read_from(&path, 0))
                .expect("read_from must never panic")
                .expect("read_from io");
            assert_eq!(offset, bytes.len() as u64, "offset must cover the file");
            for ev in events {
                match ev {
                    ServerMessage::CageAuditEvent { hook, .. } => {
                        assert!(!hook.is_empty(), "hook must be a string");
                    }
                    _ => panic!("audit tail must only emit CageAuditEvent"),
                }
            }
        }
    }
}
