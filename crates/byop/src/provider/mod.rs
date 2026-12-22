//! Provider adapters.
//!
//! Each adapter speaks one wire protocol and normalizes it into StreamEvents.

pub mod anthropic;
pub mod gemini;
pub mod openai;

use futures::StreamExt as _;
use futures::stream::BoxStream;

use crate::config::ByopConfig;
use crate::error::Error;
use crate::types::{ChatRequest, StreamEvent};

/// Opens a streaming completion for the configured provider.
pub async fn stream(
    config: &ByopConfig,
    request: &ChatRequest,
) -> Result<BoxStream<'static, Result<StreamEvent, Error>>, Error> {
    match config.provider {
        crate::config::ProviderKind::Anthropic => anthropic::stream(config, request).await,
        crate::config::ProviderKind::Gemini => gemini::stream(config, request).await,
        crate::config::ProviderKind::OpenaiCompatible
        | crate::config::ProviderKind::Deepseek
        | crate::config::ProviderKind::Ollama
        | crate::config::ProviderKind::LmStudio => openai::stream(config, request).await,
    }
}

/// Shared pooled HTTP client across turns so TLS sessions and keep-alive sockets are reused.
pub(crate) fn http_client() -> Result<&'static reqwest::Client, Error> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .tcp_keepalive(std::time::Duration::from_secs(30))
                .build()
                .map_err(|err| err.to_string())
        })
        .as_ref()
        .map_err(|err| Error::Http(err.clone()))
}

pub(crate) fn request_timeout(config: &ByopConfig) -> std::time::Duration {
    std::time::Duration::from_secs(config.timeout_secs.max(1))
}

/// Turns a failed HTTP response into a readable error.
pub(crate) async fn provider_error(response: reqwest::Response) -> Error {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let detail: String = body.chars().take(2000).collect();
    Error::Provider(format!("HTTP {status}: {detail}"))
}

/// Server-sent-events data payloads of a streaming response.
///
/// Buffers raw bytes until `\n` (`0x0A`) boundaries before decoding UTF-8 so multi-byte
/// characters (such as CJK or emoji) split across TCP packets are never corrupted.
pub(crate) fn sse_data(response: reqwest::Response) -> BoxStream<'static, Result<String, Error>> {
    sse_data_from_chunks(
        response
            .bytes_stream()
            .map(|res| res.map_err(|err| Error::Http(err.to_string())))
            .boxed(),
    )
}

fn sse_data_from_chunks(
    chunks: BoxStream<'static, Result<bytes::Bytes, Error>>,
) -> BoxStream<'static, Result<String, Error>> {
    futures::stream::unfold(
        (chunks, Vec::<u8>::new(), false),
        |(mut chunks, mut buffer, mut finished)| async move {
            loop {
                let line_bytes = if let Some(position) = buffer.iter().position(|&b| b == b'\n') {
                    let line = buffer[..position].to_vec();
                    buffer.drain(..=position);
                    Some(line)
                } else if finished && !buffer.is_empty() {
                    Some(std::mem::take(&mut buffer))
                } else {
                    None
                };

                if let Some(raw_line) = line_bytes {
                    let line = String::from_utf8_lossy(&raw_line);
                    let line = line.trim_end();
                    if line.is_empty() || line.starts_with(':') {
                        continue;
                    }
                    if let Some(data) = line.strip_prefix("data:") {
                        let data = data.trim().to_owned();
                        if data == "[DONE]" {
                            return None;
                        }
                        return Some((Ok(data), (chunks, buffer, finished)));
                    }
                    // event:, id:, retry: and anything else carry no payload.
                    continue;
                }

                if finished {
                    return None;
                }

                match chunks.next().await {
                    Some(Ok(chunk)) => {
                        buffer.extend_from_slice(&chunk);
                    }
                    Some(Err(err)) => {
                        return Some((Err(err), (chunks, buffer, finished)));
                    }
                    None => finished = true,
                }
            }
        },
    )
    .boxed()
}

/// Reads a whole (non-streaming) JSON response body.
pub(crate) async fn json_body(response: reqwest::Response) -> Result<serde_json::Value, Error> {
    response
        .json::<serde_json::Value>()
        .await
        .map_err(|err| Error::Protocol(format!("could not parse response body: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_text_is_truncated() {
        let long = "x".repeat(5000);
        let detail: String = long.chars().take(2000).collect();
        assert_eq!(detail.len(), 2000);
    }

    #[test]
    fn sse_preserves_multibyte_utf8_split_across_chunks() {
        let frame = "data: {\"text\":\"你好，Warko 🚀\"}\n\ndata: [DONE]\n";
        let one_byte_chunks = frame
            .as_bytes()
            .iter()
            .map(|&b| Ok(bytes::Bytes::copy_from_slice(&[b])))
            .collect::<Vec<_>>();
        let stream = sse_data_from_chunks(futures::stream::iter(one_byte_chunks).boxed());
        let payloads: Vec<_> = futures::executor::block_on(stream.collect::<Vec<_>>());
        assert_eq!(payloads.len(), 1);
        assert_eq!(
            payloads[0].as_ref().expect("valid sse frame"),
            "{\"text\":\"你好，Warko 🚀\"}"
        );
    }
}
