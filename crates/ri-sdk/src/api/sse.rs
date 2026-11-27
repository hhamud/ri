//! Bounded, byte-aware Server-Sent Events framing shared by provider clients.
//!
//! UTF-8 is decoded only after a complete line. Events end at a blank line;
//! multiple `data` fields are joined with newlines. EOF inside an event is an
//! error rather than a successful partial response. `[DONE]` terminates the
//! stream; keepalives and non-data fields do not produce empty messages.

use futures::{Stream, StreamExt};
use tokio::io::AsyncRead;
use tokio_util::codec::{FramedRead, LinesCodec};

/// Maximum line and assembled event size, excluding the line terminator.
pub const MAX_EVENT_BYTES: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SseError {
    #[error("invalid SSE framing: {0}")]
    Framing(#[from] tokio_util::codec::LinesCodecError),
    #[error("SSE event exceeds {MAX_EVENT_BYTES} bytes")]
    EventTooLarge,
    #[error("stream ended before an event delimiter")]
    TruncatedEvent,
}

/// Decode complete data events. Any framing error terminates the decoder.
///
/// Memory retained by this decoder is bounded independently of read chunk sizes.
pub fn decode<R>(reader: R) -> impl Stream<Item = Result<String, SseError>> + Send
where
    R: AsyncRead + Unpin + Send,
{
    let lines = FramedRead::new(reader, LinesCodec::new_with_max_length(MAX_EVENT_BYTES));
    futures::stream::unfold(Some((lines, String::new(), false)), |state| async move {
        let (mut lines, mut data, mut has_data) = state?;
        loop {
            let line = match lines.next().await {
                Some(Ok(line)) => line,
                Some(Err(error)) => return Some((Err(error.into()), None)),
                None if !has_data => return None,
                None => return Some((Err(SseError::TruncatedEvent), None)),
            };
            if line.is_empty() {
                if !has_data {
                    continue;
                }
                let event = std::mem::take(&mut data);
                if event == "[DONE]" {
                    return None;
                }
                return Some((Ok(event), Some((lines, String::new(), false))));
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((&line, ""));
            if field != "data" {
                continue;
            }
            let value = value.strip_prefix(' ').unwrap_or(value);
            let extra = value.len() + usize::from(has_data);
            if extra > MAX_EVENT_BYTES.saturating_sub(data.len()) {
                return Some((Err(SseError::EventTooLarge), None));
            }
            if has_data {
                data.push('\n');
            }
            data.push_str(value);
            has_data = true;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use tokio_util::io::StreamReader;

    async fn events(chunks: Vec<Vec<u8>>) -> Vec<Result<String, SseError>> {
        let input = futures::stream::iter(
            chunks
                .into_iter()
                .map(|chunk| Ok::<_, std::io::Error>(Bytes::from(chunk))),
        );
        decode(StreamReader::new(input)).collect().await
    }

    #[tokio::test]
    async fn every_byte_split_preserves_every_event_and_unicode() {
        let wire =
            ": keepalive\r\ndata: 👋\r\n\r\ndata:second\n\ndata: [DONE]\n\ndata: ignored\n\n"
                .as_bytes();
        for split in 0..=wire.len() {
            let result = events(vec![wire[..split].to_vec(), wire[split..].to_vec()]).await;
            let result: Vec<_> = result.into_iter().collect::<Result<_, _>>().unwrap();
            assert_eq!(result, ["👋", "second"], "split {split}");
        }
        let result = events(wire.iter().map(|byte| vec![*byte]).collect()).await;
        assert_eq!(
            result.into_iter().collect::<Result<Vec<_>, _>>().unwrap(),
            ["👋", "second"]
        );
    }

    #[tokio::test]
    async fn multiline_and_empty_data_follow_sse_contract() {
        let result = events(vec![
            b"event: delta\ndata:one\ndata: two\n\ndata:\n\n".to_vec()
        ])
        .await;
        assert_eq!(
            result.into_iter().collect::<Result<Vec<_>, _>>().unwrap(),
            ["one\ntwo", ""]
        );
    }

    #[tokio::test]
    async fn malformed_and_truncated_frames_are_terminal() {
        for wire in [
            b"data: \xff\n\n".as_slice(),
            b"data: partial\n",
            b"data: partial",
        ] {
            let result = events(vec![wire.to_vec()]).await;
            assert_eq!(result.len(), 1);
            assert!(result[0].is_err());
        }
        assert!(events(vec![]).await.is_empty());
    }

    #[tokio::test]
    async fn both_lines_and_assembled_events_have_limits() {
        let wire = format!("data: {}\n\n", "x".repeat(MAX_EVENT_BYTES));
        assert!(events(vec![wire.into_bytes()]).await[0].is_err());
        let line = format!("data: {}\n", "x".repeat(MAX_EVENT_BYTES / 2));
        let result = events(vec![format!("{line}{line}\n").into_bytes()]).await;
        assert!(matches!(result[0], Err(SseError::EventTooLarge)));
    }
}
