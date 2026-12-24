use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(crate) fn claude_branch(input: &str, previous: &str, new_session: &str) -> Result<Vec<u8>> {
    let records = input
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let mut nodes = HashMap::new();
    for (index, row) in records.iter().enumerate() {
        if row["isSidechain"] == true {
            continue;
        }
        if let Some(id) = row["uuid"].as_str() {
            ensure!(
                nodes.insert(id, index).is_none(),
                "Duplicate Claude message UUID"
            );
        }
    }
    let end = *nodes.get(previous).context("Missing Claude rewind point")?;
    let expected = records[end]["sessionId"]
        .as_str()
        .filter(|id| !id.trim().is_empty())
        .context("Missing Claude sessionId")?;
    let compacted =
        |row: &Value| row["subtype"] == "compact_boundary" || row["isCompactSummary"] == true;
    ensure!(
        !records[end..].iter().any(compacted),
        "Claude compaction crossed the rewind point"
    );
    let mut chain = HashSet::new();
    let mut current = Some(previous);
    let mut limit = end + 1;
    while let Some(id) = current {
        let index = *nodes.get(id).context("Missing Claude parent")?;
        ensure!(index < limit, "Invalid Claude ancestry");
        let row = &records[index];
        ensure!(!compacted(row), "Compacted Claude ancestry");
        ensure!(
            row["sessionId"].as_str() == Some(expected),
            "Mixed Claude sessions"
        );
        chain.insert(id);
        limit = index;
        current = match row.get("parentUuid") {
            Some(Value::Null) => None,
            Some(Value::String(parent)) => Some(parent.as_str()),
            _ => anyhow::bail!("Invalid Claude parent"),
        };
    }
    let mut output = Vec::new();
    for row in &records[..=end] {
        let message = row["uuid"].as_str().is_some_and(|id| chain.contains(id));
        let metadata = row["type"] == "file-history-snapshot"
            && row["messageId"]
                .as_str()
                .is_some_and(|id| chain.contains(id));
        if row["isSidechain"] == true || !(message || metadata) {
            continue;
        }
        let mut row = row.clone();
        if message || row.get("sessionId").is_some() {
            row["sessionId"] = new_session.into();
        }
        serde_json::to_writer(&mut output, &row)?;
        output.push(b'\n');
    }
    Ok(output)
}
