use std::sync::{Arc, Mutex};

use async_channel::{Receiver, Sender};

use crate::views::diff::ParsedChangeset;

pub type DiffKey = (String, String, usize);

pub type DiffParse = (DiffKey, ParsedChangeset);

pub struct DiffParseWorker {
    latest: Arc<Mutex<Option<(DiffKey, String)>>>,
    wake: Sender<()>,
    results: Receiver<DiffParse>,
    asked: Option<DiffKey>,
}

impl DiffParseWorker {
    pub fn start() -> Self {
        let (wake, woken) = async_channel::bounded(1);
        let (publish, results) = async_channel::unbounded();
        let latest: Arc<Mutex<Option<(DiffKey, String)>>> = Arc::new(Mutex::new(None));
        let worker_latest = Arc::clone(&latest);
        crate::transport::shared_tokio_handle().spawn_blocking(move || {
            while woken.recv_blocking().is_ok() {
                loop {
                    let job = worker_latest
                        .lock()
                        .expect("diff parse slot is never poisoned")
                        .take();
                    let Some((key, raw)) = job else { break };
                    let parsed = crate::views::diff::parse_unified_diff(&raw);
                    if publish.send_blocking((key, parsed)).is_err() {
                        return;
                    }
                }
            }
        });
        Self {
            latest,
            wake,
            results,
            asked: None,
        }
    }

    pub fn request(&mut self, key: DiffKey, raw: String) {
        if self.asked.as_ref() == Some(&key) {
            return;
        }
        *self
            .latest
            .lock()
            .expect("diff parse slot is never poisoned") = Some((key.clone(), raw));
        self.asked = Some(key);
        let _ = self.wake.try_send(());
    }

    pub fn asked(&self, key: &DiffKey) -> bool {
        self.asked.as_ref() == Some(key)
    }

    pub fn waiting(&self) -> Option<&DiffKey> {
        self.asked.as_ref()
    }

    pub fn results(&self) -> Receiver<DiffParse> {
        self.results.clone()
    }

    pub fn settle(&mut self, key: &DiffKey) {
        if self.asked.as_ref() == Some(key) {
            self.asked = None;
        }
    }

    #[cfg(all(test, feature = "visual-capture"))]
    pub fn forget(&mut self) {
        self.asked = None;
    }

    #[cfg(test)]
    pub fn queued(&self) -> Option<DiffKey> {
        self.latest
            .lock()
            .expect("diff parse slot is never poisoned")
            .as_ref()
            .map(|(key, _)| key.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn patch(lines: usize, tag: &str) -> String {
        let mut diff = String::from("--- a/file.txt\n+++ b/file.txt\n");
        diff.push_str(&format!("@@ -1,{lines} +1,{lines} @@\n"));
        for line in 0..lines {
            diff.push_str(&format!(" {tag} line {line}\n"));
        }
        diff
    }

    fn key(index: usize) -> DiffKey {
        ("s".into(), "m".into(), index)
    }

    fn drain(worker: &DiffParseWorker, budget: Duration) -> Vec<DiffParse> {
        let results = worker.results();
        let deadline = std::time::Instant::now() + budget;
        let mut seen = Vec::new();
        while seen.is_empty() && std::time::Instant::now() < deadline {
            match results.recv_blocking() {
                Ok(result) => seen.push(result),
                Err(_) => return seen,
            }
        }
        while let Ok(result) = results.try_recv() {
            seen.push(result);
        }
        std::thread::sleep(Duration::from_millis(50));
        while let Ok(result) = results.try_recv() {
            seen.push(result);
        }
        seen
    }

    #[test]
    fn a_superseded_backlog_parses_only_the_newest_patch() {
        let mut worker = DiffParseWorker::start();
        let body = patch(600, "keep");
        for index in 1..=500 {
            worker.request(key(index), body.clone());
        }
        assert_eq!(
            worker.queued().map(|queued| queued.2),
            Some(500),
            "the slot holds the newest request, not a queue of every frame"
        );

        let results = drain(&worker, Duration::from_secs(10));
        assert!(
            !results.is_empty(),
            "the patch the panel is waiting for is parsed"
        );
        assert!(
            results.len() < 500,
            "500 requests must not become 500 parses: {} ran",
            results.len()
        );
        assert_eq!(
            results.last().map(|(key, _)| key.2),
            Some(500),
            "the newest patch is parsed after whatever was already in hand"
        );
    }

    #[test]
    fn one_request_parses_and_reports_the_same_content() {
        let mut worker = DiffParseWorker::start();
        worker.request(key(1), patch(30, "keep"));
        assert!(worker.asked(&key(1)), "the panel is waiting for it");

        let results = drain(&worker, Duration::from_secs(10));
        let (parsed_key, parsed) = results.into_iter().next().expect("a parsed patch");
        assert_eq!(parsed_key, key(1));
        assert_eq!(
            parsed.files.first().map(|file| file.path.to_string()),
            Some("file.txt".to_string())
        );
        worker.settle(&parsed_key);
        assert!(!worker.asked(&key(1)), "nothing is in flight afterwards");
    }

    #[test]
    fn asking_for_a_patch_already_in_flight_does_not_queue_a_second_one() {
        let mut worker = DiffParseWorker::start();
        worker.request(key(1), patch(4, "keep"));
        worker.request(key(1), patch(4, "keep"));
        assert!(worker.asked(&key(1)));
        let results = drain(&worker, Duration::from_secs(10));
        assert_eq!(
            results
                .iter()
                .filter(|(key, _)| *key == self::key(1))
                .count(),
            1,
            "a repeated frame must not re-submit the same patch"
        );
    }
}
