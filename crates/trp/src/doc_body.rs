use crate::hc::{self, Entry, Peer, WINDOW};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

const MAX_BYTES: usize = 1024 * 1024;
const SLOT_BYTES: usize = (MAX_BYTES - 1) / WINDOW - 1;
const LIMIT_MESSAGE: &str = "This Manager command exceeds the 1 MiB named-document limit";

#[derive(Debug)]
pub(crate) struct InvalidBody(&'static str);

impl std::fmt::Display for InvalidBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for InvalidBody {}

pub(crate) fn slot_name(channel: &str, slot: u8) -> Result<String> {
    ensure!(
        usize::from(slot) < WINDOW,
        InvalidBody("Invalid named-document slot")
    );
    Ok(format!("{channel}{}", char::from(b'a' + slot)))
}

pub(crate) async fn pack(
    peer: &mut Peer,
    on: Option<&str>,
    channel: &str,
    entry: &mut Entry,
    accepts_ref: bool,
) -> Result<()> {
    let mut body = entry.clone();
    body.seq = u64::MAX;
    let bytes = serde_json::to_vec(&[&body])?.len();
    if bytes <= SLOT_BYTES {
        return Ok(());
    }
    let error = if bytes > MAX_BYTES {
        Some(LIMIT_MESSAGE)
    } else if !accepts_ref {
        Some("Upgrade trp to read this Manager command response")
    } else {
        None
    };
    if let Some(error) = error {
        ensure!(entry.kind == "reply", "{error}");
        entry.data = json!({"error":{"code":-32602,"message":error}});
        return Ok(());
    }
    let _active = if entry.kind == "request" {
        Some(crate::retirement::active_request(
            &hc::pane()?,
            entry.generation(),
        )?)
    } else {
        None
    };
    let name = slot_name(channel, entry.slot.context("Missing named-document slot")?)?;
    let id = entry.request_id.as_ref().context("Missing request ID")?;
    loop {
        let old = peer.get(&name, on).await?;
        if old.contains(&body) {
            break;
        }
        ensure!(
            old.entries()
                .iter()
                .all(|e| e.generation() <= body.generation()),
            "doc launch retired"
        );
        match peer.set(&name, on, old.version, json!([&body])).await {
            Ok(_) => break,
            Err(e) if matches!(hc::kind(&e), Some("conflict" | "unavailable")) => (),
            Err(e) => return Err(e),
        }
    }
    entry.body_ref = Some(id.clone());
    entry.data = if entry.kind == "request" {
        json!({"method":body.data["method"],"acceptBodyRef":true})
    } else {
        Value::Null
    };
    Ok(())
}

pub(crate) async fn release_request(peer: &mut Peer, channel: &str, entry: &Entry) -> Result<()> {
    let name = slot_name(channel, entry.slot.context("Missing named-document slot")?)?;
    let doc = peer.get(&name, None).await?;
    if doc.contains(entry) {
        peer.set(&name, None, doc.version, Value::Null).await?;
    }
    Ok(())
}

pub(crate) async fn unpack(
    peer: &mut Peer,
    on: Option<&str>,
    channel: &str,
    entry: &Entry,
) -> Result<Value> {
    let Some(id) = &entry.body_ref else {
        return Ok(entry.data.clone());
    };
    ensure!(
        entry.request_id.as_ref() == Some(id),
        InvalidBody("Invalid named-document reference")
    );
    let name = slot_name(
        channel,
        entry
            .slot
            .ok_or(InvalidBody("Missing named-document slot"))?,
    )?;
    let doc = peer.get(&name, on).await?;
    let body = doc
        .entries()
        .first()
        .filter(|body| {
            body.token == entry.token
                && body.slot == entry.slot
                && body.request_id == entry.request_id
                && body.kind == entry.kind
        })
        .ok_or(InvalidBody(
            "The named-document body is no longer available",
        ))?;
    ensure!(
        entry.kind != "request" || body.data["method"] == entry.data["method"],
        InvalidBody("Invalid named-document method")
    );
    let data = body.data.clone();
    if entry.kind == "reply" {
        let _ = peer.set(&name, on, doc.version, Value::Null).await;
    }
    Ok(data)
}

#[cfg(test)]
mod reply_size_tests {
    use super::*;

    #[tokio::test]
    async fn unsupported_and_oversized_replies_use_small_inline_errors() -> Result<()> {
        let (socket, _other) = tokio::net::UnixStream::pair()?;
        let mut peer = Peer::from_stream(socket);
        for (bytes, accepts_ref, message) in [
            (SLOT_BYTES, false, "Upgrade trp"),
            (MAX_BYTES, true, "1 MiB"),
        ] {
            let mut reply = Entry {
                seq: 1,
                token: "fixture".into(),
                request_id: Some("sample".into()),
                slot: Some(0),
                body_ref: None,
                kind: "reply".into(),
                data: json!({"result":"x".repeat(bytes)}),
            };
            pack(&mut peer, None, "trp.test.r", &mut reply, accepts_ref).await?;
            assert!(reply.body_ref.is_none());
            assert_eq!(reply.data["error"]["code"], -32602);
            assert!(
                reply.data["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains(message)
            );
            assert!(serde_json::to_vec(&reply)?.len() < SLOT_BYTES);
        }
        Ok(())
    }
}
