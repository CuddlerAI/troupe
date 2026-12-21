use super::*;
use troupe_contract::domain::{ContextUsage, QuotaLimitNotice};

fn model_window(model: &str) -> Option<u64> {
    let model = model.to_ascii_lowercase().replace('_', "-");
    let model = model.strip_prefix("models/").unwrap_or(&model);
    let mut base = model;
    while let Some((name, suffix)) = base.rsplit_once('-') {
        match suffix {
            "high" | "xhigh" | "medium" | "low" | "thinking" | "preview" => base = name,
            _ => break,
        }
    }
    if base.starts_with("claude-") && base.ends_with("[1m]") {
        return Some(1_000_000);
    }
    match base {
        "claude-opus-4-6" | "claude-opus-4-7" | "claude-opus-4-8" | "claude-sonnet-4-6"
        | "claude-opus-5" | "claude-sonnet-5" | "claude-opus-5-5" | "claude-sonnet-5-5"
        | "claude-haiku-5-5" => Some(1_000_000),
        "claude-haiku-4-5"
        | "claude-haiku-4-5-20251001"
        | "claude-sonnet-4-5"
        | "claude-sonnet-4-5-20250929"
        | "claude-opus-4-5"
        | "claude-opus-4-5-20251101"
        | "claude-opus-4-1"
        | "claude-3-5-sonnet-20241022" => Some(200_000),
        "gemini-2.5-pro"
        | "gemini-2.5-flash"
        | "gemini-2.5-flash-lite"
        | "gemini-3-pro"
        | "gemini-3-flash"
        | "gemini-3.1-pro"
        | "gemini-3.8-flash"
        | "gemini-4-neon" => Some(1_048_576),
        "gpt-5" => Some(400_000),
        "gpt-6.2-astra" | "gpt-6.2-sol" => Some(1_050_000),
        "gpt-4o" | "gpt-4o-mini" => Some(128_000),
        "gpt-4.1" | "gpt-4.1-mini" | "gpt-4.1-nano" => Some(1_047_576),
        _ => None,
    }
}

fn percent(used: u64, window: Option<u64>) -> Option<u8> {
    window
        .filter(|n| *n > 0)
        .map(|n| ((100 * u128::from(used) + u128::from(n / 2)) / u128::from(n)).min(100) as u8)
}

fn tokens(cli: &Cli, counts: &Value, window: Option<u64>) -> Option<ContextUsage> {
    let input_tokens = counts["input_tokens"].as_u64();
    let output_tokens = counts["output_tokens"].as_u64();
    let cache_read_tokens = counts[match cli {
        Cli::Claude => "cache_read_input_tokens",
        Cli::Codex => "cached_input_tokens",
        Cli::Agy => "cache_read_tokens",
    }]
    .as_u64();
    let sum = |fields: &[Option<u64>]| fields.iter().flatten().copied().reduce(u64::saturating_add);
    let used_tokens = match cli {
        Cli::Claude => sum(&[
            input_tokens,
            counts["cache_creation_input_tokens"].as_u64(),
            cache_read_tokens,
        ]),
        Cli::Codex => counts["total_tokens"]
            .as_u64()
            .or_else(|| sum(&[input_tokens, output_tokens])),
        Cli::Agy => sum(&[input_tokens, cache_read_tokens, output_tokens]),
    }?;
    let context_window = window.filter(|size| *size > 0);
    Some(ContextUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        used_tokens,
        context_window,
        percent: percent(used_tokens, context_window),
        updated_at: String::new(),
    })
}

pub(crate) fn statusline(tx: &Transaction, short: &str, body: &Value) -> Result<()> {
    let window = &body["context_window"];
    if !window.is_object() {
        return Ok(());
    }
    let id: Option<String> = tx.query_row(
        "SELECT owner FROM doc_owners JOIN manager_clis ON session=owner WHERE kind='session' AND short=? AND cli='claude' AND transcript_stopped=0",
        [short], |r| r.get(0),
    ).optional()?;
    let Some(id) = id else { return Ok(()) };
    let mut session: Session = store::get(tx, "session", &id)?;
    if let (Some(reported), Some(current)) =
        (body["session_id"].as_str(), session.cli_sessions.last())
        && reported != current.session_id
    {
        return Ok(());
    }
    let size = window["context_window_size"]
        .as_u64()
        .filter(|size| *size > 0);
    let reported = window["used_percentage"]
        .as_f64()
        .map(|n| n.clamp(0.0, 100.0));
    let mut sample = tokens(&Cli::Claude, &window["current_usage"], size);
    if sample.is_none()
        && let (Some(size), Some(used)) = (size, reported)
    {
        sample = Some(ContextUsage {
            used_tokens: (size as f64 * used / 100.0).round() as u64,
            context_window: Some(size),
            percent: None,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            updated_at: String::new(),
        });
    }
    if let Some(mut sample) = sample {
        sample.context_window = size.or_else(|| session.context_usage.as_ref()?.context_window);
        sample.percent = reported
            .map(|n| n.round() as u8)
            .or_else(|| percent(sample.used_tokens, sample.context_window));
        sample.updated_at = crate::board::timestamp(tx)?;
        session.context_usage = Some(sample);
        store::put(tx, "session", &id, &session)?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Batch {
    usage: Option<Option<ContextUsage>>,
    quota: Option<Option<QuotaLimitNotice>>,
}

impl Batch {
    pub(super) fn observe(
        &mut self,
        db: &Connection,
        cli: &Cli,
        record: &Value,
        items: &[Item],
    ) -> Result<()> {
        if items.iter().any(|item| matches!(item, Item::Compaction)) {
            self.usage = Some(None);
            return Ok(());
        }
        if matches!(cli, Cli::Codex) && self.quota.is_none()
            && items.iter().any(|item| matches!(item, Item::Manager(text) if super::super::quota::screen_line(text).is_none()))
        {
            self.quota = Some(None);
        }
        let sample = match cli {
            Cli::Claude
                if record["type"] == "assistant"
                    && !["isSidechain", "isMeta", "isCompactSummary"]
                        .iter()
                        .any(|k| record[*k] == true) =>
            {
                let message = &record["message"];
                tokens(
                    cli,
                    &message["usage"],
                    message["model"].as_str().and_then(model_window),
                )
            }
            Cli::Codex
                if record["type"] == "event_msg" && record["payload"]["type"] == "token_count" =>
            {
                let payload = &record["payload"];
                if let Some(quota) = super::super::quota::codex_notice(db, &payload["rate_limits"])?
                {
                    self.quota = Some(quota);
                }
                let info = &payload["info"];
                tokens(
                    cli,
                    &info["last_token_usage"],
                    info["model_context_window"].as_u64(),
                )
            }
            Cli::Agy => tokens(cli, record, record["model"].as_str().and_then(model_window)),
            _ => None,
        };
        if let Some(sample) = sample {
            self.usage = Some(Some(sample));
        }
        Ok(())
    }

    pub(super) fn save(self, tx: &Transaction, transcript: &Transcript) -> Result<()> {
        if self.usage.is_none() && self.quota.is_none() {
            return Ok(());
        }
        let active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM manager_clis WHERE session=? AND cli=? AND transcript_path=? AND transcript_stopped=0)",
            params![transcript.session, cli_name(&transcript.cli)?, transcript.path], |row| row.get(0),
        )?;
        if !active {
            return Ok(());
        }
        let mut session: Session = store::get(tx, "session", &transcript.session)?;
        let mut changed = false;
        if let Some(mut update) = self.usage {
            if let Some(sample) = &mut update {
                if matches!(transcript.cli, Cli::Claude) {
                    let reported: Option<u64> = tx.query_row(
                        "SELECT json_extract(data,'$.context_window.context_window_size') FROM doc_reports WHERE short=?1 AND kind='statusline'
                         AND (json_extract(data,'$.session_id')=?2 OR json_extract(data,'$.transcript_path')=?3)
                         AND json_type(data,'$.context_window.context_window_size')='integer'
                         AND json_extract(data,'$.context_window.context_window_size')>0 ORDER BY seq DESC LIMIT 1",
                        params![session.manager_short_id.0, session.cli_sessions.last().map(|cli| &cli.session_id), transcript.path],
                        |row| row.get(0),
                    ).optional()?;
                    sample.context_window = reported
                        .or_else(|| session.context_usage.as_ref()?.context_window)
                        .or(sample.context_window);
                    sample.percent = percent(sample.used_tokens, sample.context_window);
                }
                sample.updated_at = crate::board::timestamp(tx)?;
            }
            changed = session.context_usage != update;
            session.context_usage = update;
        }
        if let Some(notice) = self.quota {
            if let Some(limit) = &notice {
                super::super::quota::note_codex_rollout(tx, &session, &transcript.path, limit)?;
            }
            changed |= session.quota_limit != notice;
            session.quota_limit = notice;
        }
        if changed {
            store::put(tx, "session", &transcript.session, &session)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{feed, fixture_for};
    use super::*;

    fn report(db: &mut Connection, cli: &Cli, session_id: &str, path: &str) -> Result<()> {
        let tx = db.transaction()?;
        let body = match cli {
            Cli::Agy => {
                json!({"hookEventName":"SessionStart","conversationId":session_id,"transcriptPath":path})
            }
            _ => {
                json!({"hook_event_name":"SessionStart","source":"startup","session_id":session_id,"transcript_path":path})
            }
        };
        hook(&tx, "m1", &body)?;
        tx.commit()?;
        Ok(())
    }

    fn stored(db: &Connection) -> Result<Session> {
        store::get(db, "session", "session:s")
    }

    #[test]
    fn claude_statusline_transcript_compaction_and_new_cli_session() -> Result<()> {
        let (_dir, mut store, transcript) = fixture_for(Cli::Claude);
        report(&mut store.db, &Cli::Claude, "old", "p")?;
        let tx = store.db.transaction()?;
        let body = json!({"session_id":"old","context_window":{"context_window_size":10_000,"used_percentage":95,
            "current_usage":{"input_tokens":500,"cache_read_input_tokens":8000,"cache_creation_input_tokens":1000,"output_tokens":27}}});
        tx.execute(
            "INSERT INTO doc_reports(short,seq,kind,data) VALUES('m1',10,'statusline',?)",
            [body.to_string()],
        )?;
        statusline(&tx, "m1", &body)?;
        tx.commit()?;
        let sample = stored(&store.db)?.context_usage.unwrap();
        assert_eq!(sample.used_tokens, 9500);
        assert_eq!(sample.output_tokens, Some(27));
        assert_eq!(sample.percent, Some(95));
        assert!(!sample.updated_at.is_empty());
        let assistant = json!({"type":"assistant","message":{"content":"reply","model":"claude-opus-4-6","usage":{"input_tokens":470,"cache_read_input_tokens":530}}});
        feed(
            &mut store,
            &transcript,
            &(assistant.to_string() + "\n"),
            false,
        );
        let sample = stored(&store.db)?.context_usage.unwrap();
        assert_eq!(sample.used_tokens, 1000);
        assert_eq!(sample.context_window, Some(10_000));
        assert_eq!(sample.percent, Some(10));
        feed(
            &mut store,
            &transcript,
            "{\"type\":\"system\",\"subtype\":\"compact_boundary\"}\n",
            false,
        );
        assert!(stored(&store.db)?.context_usage.is_none());
        let assistant = json!({"type":"assistant","message":{"content":"after compact","model":"claude-sonnet-4-6","usage":{"input_tokens":2700}}});
        feed(
            &mut store,
            &transcript,
            &(assistant.to_string() + "\n"),
            false,
        );
        assert_eq!(stored(&store.db)?.context_usage.unwrap().used_tokens, 2700);
        assert_eq!(
            stored(&store.db)?.context_usage.unwrap().context_window,
            Some(10_000)
        );
        report(&mut store.db, &Cli::Claude, "new", "another")?;
        let tx = store.db.transaction()?;
        statusline(&tx, "m1", &body)?;
        tx.commit()?;
        feed(
            &mut store,
            &transcript,
            "{\"type\":\"assistant\",\"message\":{\"content\":\"late\",\"usage\":{\"input_tokens\":8000}}}\n",
            false,
        );
        assert!(stored(&store.db)?.context_usage.is_none());
        Ok(())
    }

    #[test]
    fn codex_updates_last_context_and_quota_independently() -> Result<()> {
        let (_dir, mut store, transcript) = fixture_for(Cli::Codex);
        report(&mut store.db, &Cli::Codex, "c", "p")?;
        let count = |info: Value, rates: Value| {
            json!({"type":"event_msg","payload":{"type":"token_count","info":info,"rate_limits":rates}}).to_string()+"\n"
        };
        let info = json!({"last_token_usage":{"input_tokens":190,"cached_input_tokens":150,"output_tokens":10,"total_tokens":200},
            "model_context_window":400,"total_token_usage":{"total_tokens":10000}});
        let limit = json!({"primary":{"used_percent":20},"secondary":{"used_percent":100.0,"window_minutes":10080,"resets_at":1893456000}});
        feed(&mut store, &transcript, &count(info, limit), false);
        let session = stored(&store.db)?;
        let sample = session.context_usage.unwrap();
        assert_eq!(sample.used_tokens, 200);
        assert_eq!(sample.context_window, Some(400));
        assert_eq!(sample.percent, Some(50));
        assert_eq!(sample.cache_read_tokens, Some(150));
        let limit = session.quota_limit.unwrap();
        assert_eq!(limit.window.as_deref(), Some("seven_day"));
        assert_eq!(limit.resets_at.as_deref(), Some("2030-01-01T00:00:00Z"));
        feed(
            &mut store,
            &transcript,
            &count(Value::Null, json!({"primary":{"used_percent":5}})),
            false,
        );
        let session = stored(&store.db)?;
        assert!(session.quota_limit.is_none());
        assert_eq!(session.context_usage.unwrap(), sample);
        Ok(())
    }

    #[test]
    fn codex_rollout_flags_queue_only_confirmed_exhaustion() -> Result<()> {
        let (_dir, mut store, transcript) = fixture_for(Cli::Codex);
        report(&mut store.db, &Cli::Codex, "c", "p")?;
        for (rates, queued) in [
            (
                json!({"rate_limit_reached_type":null,"spend_control_reached":false}),
                false,
            ),
            (json!({"rate_limit_reached_type":"workspace_limit"}), true),
            (json!({"spend_control_reached":true}), true),
        ] {
            let line =
                json!({"type":"event_msg","payload":{"type":"token_count","rate_limits":rates}})
                    .to_string()
                    + "\n";
            feed(&mut store, &transcript, &line, false);
            assert_eq!(
                store
                    .db
                    .execute("DELETE FROM manager_signals WHERE session='session:s'", [])?,
                usize::from(queued)
            );
        }
        Ok(())
    }

    #[test]
    fn agy_known_windows_and_unknown_model_remain_distinct() -> Result<()> {
        let (_dir, mut store, transcript) = fixture_for(Cli::Agy);
        report(&mut store.db, &Cli::Agy, "a", "p")?;
        let step = |index: usize, model: &str| {
            json!({"step_index":index,"type":"PLANNER_RESPONSE","model":model,
            "content":"reply","input_tokens":3900,"cache_read_tokens":6000,"output_tokens":100})
            .to_string()
                + "\n"
        };
        for (index, (model, expected)) in [
            ("gemini-3.8-flash-medium", Some(1_048_576)),
            ("gemini-3.1-pro-preview-high", Some(1_048_576)),
            (
                "models/gemini-3.1-pro-thinking-preview-xhigh",
                Some(1_048_576),
            ),
            ("claude-haiku-4-5", Some(200_000)),
            ("claude-sonnet-4-5[1m]-high", Some(1_000_000)),
            ("gpt-4o", Some(128_000)),
            ("model-not-mapped-preview-high", None),
        ]
        .into_iter()
        .enumerate()
        {
            feed(&mut store, &transcript, &step(index, model), false);
            let sample = stored(&store.db)?.context_usage.unwrap();
            assert_eq!(sample.used_tokens, 10_000);
            assert_eq!(sample.cache_read_tokens, Some(6000));
            assert_eq!(sample.context_window, expected);
            assert_eq!(sample.percent, percent(10_000, expected));
        }
        assert_eq!(model_window("claude-sonnet-4-5[1m]"), Some(1_000_000));
        Ok(())
    }

    #[test]
    fn normal_claude_stop_and_relaunch_clear_the_quota_notice() -> Result<()> {
        let (_dir, mut store, _) = fixture_for(Cli::Claude);
        report(&mut store.db, &Cli::Claude, "a", "p")?;
        let failure = json!({"hook_event_name":"StopFailure","session_id":"a","error":"rate_limit",
            "last_assistant_message":"You've hit your weekly limit"});
        let tx = store.db.transaction()?;
        hook(&tx, "m1", &failure)?;
        assert_eq!(
            stored(&tx)?.quota_limit.unwrap().window.as_deref(),
            Some("seven_day")
        );
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"Stop","session_id":"a","last_assistant_message":"Done"}),
        )?;
        assert!(stored(&tx)?.quota_limit.is_none());
        hook(&tx, "m1", &failure)?;
        hook(
            &tx,
            "m1",
            &json!({"hook_event_name":"StopFailure","session_id":"a","error":"rate_limit"}),
        )?;
        assert!(stored(&tx)?.quota_limit.is_some());
        before_launch(&tx, &SessionId("session:s".into()))?;
        assert!(stored(&tx)?.quota_limit.is_none());
        tx.commit()?;
        Ok(())
    }
}
