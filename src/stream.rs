//! Reuse sockets across turns. Stream display updates only, never execute a fragment.
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read},
    sync::OnceLock,
    time::Duration,
};

#[derive(Debug)]
pub struct Transient(pub String);
impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Transient {}
pub fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(35))
            .timeout(Duration::from_secs(90))
            .build()
    })
}
pub fn send(
    req: ureq::Request,
    body: Value,
    provider: &str,
    anthropic: bool,
    cb: Option<&mut dyn FnMut(&str)>,
) -> Result<String> {
    let response = match req
        .set("Accept", "text/event-stream, application/json")
        .send_string(&body.to_string())
    {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) if matches!(code, 408 | 500 | 502 | 503 | 504 | 529) => {
            return Err(
                Transient(format!("{provider} temporarily unavailable (HTTP {code})")).into(),
            )
        }
        Err(ureq::Error::Status(code, _)) => {
            bail!("{provider} HTTP {code}. Check credentials, quota, model and streaming support.")
        }
        Err(ureq::Error::Transport(t)) => match t.kind() {
            ureq::ErrorKind::Io | ureq::ErrorKind::ConnectionFailed | ureq::ErrorKind::Dns => {
                return Err(Transient(format!("Connection to {provider} interrupted")).into())
            }
            _ => bail!("Cannot connect to {provider}. Check endpoint and TLS settings."),
        },
    };
    ensure!(
        response.status() == 200,
        "Provider did not return a successful response"
    );
    let sse = response
        .content_type()
        .eq_ignore_ascii_case("text/event-stream");
    let input = BufReader::new(response.into_reader().take(2 * 1024 * 1024));
    if sse {
        return events(input, anthropic, cb);
    }
    let v: Value = serde_json::from_reader(input)?;
    ensure!(
        v["choices"][0]["finish_reason"] != "length" && v["stop_reason"] != "max_tokens",
        "Truncated model output"
    );
    let text = if anthropic {
        v["content"]
            .as_array()
            .and_then(|arr| {
                arr.iter()
                    .find(|b| b["type"] == "text")
                    .or_else(|| arr.first())
            })
            .and_then(|b| b["text"].as_str())
    } else {
        v["choices"][0]["message"]["content"].as_str()
    };
    Ok(text.context("No assistant text returned")?.into())
}
fn events(
    mut input: impl BufRead,
    anthropic: bool,
    mut cb: Option<&mut dyn FnMut(&str)>,
) -> Result<String> {
    let mut result = String::new();
    let mut data = String::new();
    let mut line = String::new();
    let mut done = false;
    loop {
        line.clear();
        let n = input
            .read_line(&mut line)
            .map_err(|_| Transient("Provider stream interrupted".into()))?;
        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(part) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n')
            }
            data.push_str(part.strip_prefix(' ').unwrap_or(part));
            ensure!(data.len() <= 512 * 1024, "Oversized streaming event");
        } else if line.is_empty() && !data.is_empty() {
            if !anthropic && data.trim() == "[DONE]" {
                done = true;
                break;
            }
            let v: Value = serde_json::from_str(&data).context("Invalid stream event")?;
            data.clear();
            ensure!(
                v["error"].is_null() && v["type"] != "error",
                "Provider reported a stream error"
            );
            if anthropic && v["type"] == "message_stop" {
                done = true;
                break;
            }
            let part = if anthropic {
                ensure!(
                    v["delta"]["stop_reason"] != "max_tokens",
                    "Truncated Anthropic reply"
                );
                if v["delta"]["type"] == "thinking_delta" {
                    if let (Some(f), Some(th)) = (cb.as_deref_mut(), v["delta"]["thinking"].as_str())
                    {
                        f(th);
                    }
                    None
                } else {
                    v["delta"]["text"].as_str()
                }
            } else {
                let choice = &v["choices"][0];
                ensure!(
                    !matches!(
                        choice["finish_reason"].as_str(),
                        Some("length" | "content_filter")
                    ),
                    "Incomplete model reply"
                );
                if let (Some(f), Some(th)) = (
                    cb.as_deref_mut(),
                    choice["delta"]["reasoning_content"]
                        .as_str()
                        .or_else(|| choice["delta"]["reasoning"].as_str()),
                ) {
                    f(th);
                }
                choice["delta"]["content"].as_str()
            };
            if let Some(part) = part {
                ensure!(result.len() + part.len() <= 128 * 1024, "Plan too large");
                result.push_str(part);
                if let Some(f) = cb.as_deref_mut() {
                    f(part)
                }
            }
        }
        if n == 0 {
            break;
        }
    }
    if !done {
        return Err(Transient("Stream ended before completion".into()).into());
    }
    // Drain the HTTP body (including the last chunk) so ureq can pool the connection.
    let _ = std::io::copy(&mut input, &mut std::io::sink());
    ensure!(!result.trim().is_empty(), "Empty model reply");
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_formats_and_incomplete() {
        let mut chunks = Vec::new();
        let wire=": ping\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"!\"}}]}\n\ndata: [DONE]\n\n";
        assert_eq!(
            events(
                wire.as_bytes(),
                false,
                Some(&mut |s| chunks.push(s.to_owned()))
            )
            .unwrap(),
            "Hi!"
        );
        assert_eq!(chunks, ["Hi", "!"]);
        assert!(events(
            wire.split("data: [DONE]").next().unwrap().as_bytes(),
            false,
            None
        )
        .unwrap_err()
        .is::<Transient>());
        let a="event: content_block_delta\ndata: {\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"checking e1\"}}\n\nevent: content_block_delta\ndata: {\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n";
        let mut thoughts = Vec::new();
        assert_eq!(
            events(a.as_bytes(), true, Some(&mut |s| thoughts.push(s.to_owned()))).unwrap(),
            "hello"
        );
        assert_eq!(thoughts, ["checking e1", "hello"]);
        assert!(events(b"data: {\"error\":{}}\n\n".as_slice(), false, None).is_err());
    }
    #[test]
    fn two_turns_share_one_socket() {
        use std::{io::Write, net::TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            for _ in 0..2 {
                let mut h = String::new();
                while !h.ends_with("\r\n\r\n") {
                    assert!(r.read_line(&mut h).unwrap() > 0)
                }
                let len = h
                    .to_lowercase()
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut b = vec![0; len];
                r.read_exact(&mut b).unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["stream"], true);
                let body =
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
                write!(s,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",body.len(),body).unwrap();
            }
        });
        for _ in 0..2 {
            assert_eq!(
                send(
                    agent().post(&url),
                    serde_json::json!({"stream":true}),
                    "test",
                    false,
                    None
                )
                .unwrap(),
                "ok"
            )
        }
        worker.join().unwrap();
    }
}
