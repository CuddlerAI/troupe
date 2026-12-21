use rusqlite::{
    Connection, ToSql,
    types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    Pending,
    Sending,
    Sent,
    Checking,
    CheckingScreen,
    Stopping,
    Failed,
    Complete,
}

impl Delivery {
    pub(in crate::control::sessions) const ALL: [Self; 8] = [
        Self::Pending,
        Self::Sending,
        Self::Sent,
        Self::Checking,
        Self::CheckingScreen,
        Self::Stopping,
        Self::Failed,
        Self::Complete,
    ];

    pub(in crate::control::sessions) const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Checking => "checking",
            Self::CheckingScreen => "checkingScreen",
            Self::Stopping => "stopping",
            Self::Failed => "failed",
            Self::Complete => "complete",
        }
    }

    pub(in crate::control::sessions) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "sending" => Some(Self::Sending),
            "sent" => Some(Self::Sent),
            "checking" => Some(Self::Checking),
            "checkingScreen" => Some(Self::CheckingScreen),
            "stopping" => Some(Self::Stopping),
            "failed" => Some(Self::Failed),
            "complete" => Some(Self::Complete),
            _ => None,
        }
    }

    pub(in crate::control::sessions) const fn is_launch_failed(self) -> bool {
        match self {
            Self::CheckingScreen | Self::Stopping | Self::Failed => true,
            Self::Pending | Self::Sending | Self::Sent | Self::Checking | Self::Complete => false,
        }
    }

    pub(in crate::control::sessions) const fn needs_launch_task(self) -> bool {
        match self {
            Self::Pending | Self::Sending | Self::Sent | Self::Checking | Self::CheckingScreen => {
                true
            }
            Self::Stopping | Self::Failed | Self::Complete => false,
        }
    }

    pub(in crate::control::sessions) const fn is_active_launch(self) -> bool {
        match self {
            Self::Pending | Self::Sending | Self::Sent | Self::Checking => true,
            Self::CheckingScreen | Self::Stopping | Self::Failed | Self::Complete => false,
        }
    }

    pub(in crate::control::sessions) const fn allows_relaunch(self) -> bool {
        match self {
            Self::Complete | Self::Failed | Self::CheckingScreen => true,
            Self::Pending | Self::Sending | Self::Sent | Self::Checking | Self::Stopping => false,
        }
    }

    pub(in crate::control::sessions) const fn is_before_first_sent(self) -> bool {
        match self {
            Self::Pending | Self::Sending => true,
            Self::Sent
            | Self::Checking
            | Self::CheckingScreen
            | Self::Stopping
            | Self::Failed
            | Self::Complete => false,
        }
    }

    pub(in crate::control::sessions) const fn completes_on_watch_recovery(self) -> bool {
        match self {
            Self::Sending | Self::Sent => true,
            Self::Pending
            | Self::Checking
            | Self::CheckingScreen
            | Self::Stopping
            | Self::Failed
            | Self::Complete => false,
        }
    }

    pub(in crate::control::sessions) const fn accepts_dispatch(self) -> bool {
        match self {
            Self::Sent | Self::Complete => true,
            Self::Pending
            | Self::Sending
            | Self::Checking
            | Self::CheckingScreen
            | Self::Stopping
            | Self::Failed => false,
        }
    }

    pub(in crate::control::sessions) const fn is_stop_cleanup_state(self) -> bool {
        match self {
            Self::Stopping | Self::Failed => true,
            Self::Pending
            | Self::Sending
            | Self::Sent
            | Self::Checking
            | Self::CheckingScreen
            | Self::Complete => false,
        }
    }

    pub(in crate::control::sessions) const fn finishes_on_clean_exit(self) -> bool {
        match self {
            Self::Pending | Self::Sent | Self::Checking => true,
            Self::Sending
            | Self::CheckingScreen
            | Self::Stopping
            | Self::Failed
            | Self::Complete => false,
        }
    }

    pub(crate) const fn is_unfinished(self) -> bool {
        match self {
            Self::Pending
            | Self::Sending
            | Self::Sent
            | Self::Checking
            | Self::CheckingScreen
            | Self::Stopping => true,
            Self::Failed | Self::Complete => false,
        }
    }

    pub(crate) fn sql_in(predicate: fn(Self) -> bool) -> String {
        let mut out = String::from("(");
        let mut first = true;
        for state in Self::ALL {
            if predicate(state) {
                if !first {
                    out.push(',');
                }
                first = false;
                out.push('\'');
                out.push_str(state.as_str());
                out.push('\'');
            }
        }
        out.push(')');
        out
    }

    pub(in crate::control::sessions) fn has_failed_launch(
        db: &Connection,
        pane: &str,
    ) -> rusqlite::Result<bool> {
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM pane_launches WHERE pane=? AND delivery IN {})",
            Self::sql_in(Self::is_launch_failed)
        );
        db.query_row(&sql, [pane], |row| row.get(0))
    }

    pub(in crate::control::sessions) fn is_before_first_sent_for(
        db: &Connection,
        pane: &str,
    ) -> rusqlite::Result<bool> {
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM pane_launches WHERE pane=? AND delivery IN {})",
            Self::sql_in(Self::is_before_first_sent)
        );
        db.query_row(&sql, [pane], |row| row.get(0))
    }

    pub(in crate::control::sessions) fn accepts_dispatch_for(
        db: &Connection,
        pane: &str,
    ) -> rusqlite::Result<bool> {
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM pane_launches WHERE pane=? AND delivery IN {})",
            Self::sql_in(Self::accepts_dispatch)
        );
        db.query_row(&sql, [pane], |row| row.get(0))
    }
}

impl FromSql for Delivery {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let raw = value.as_str()?;
        Self::parse(raw).ok_or_else(|| {
            FromSqlError::Other(
                anyhow::anyhow!("Unknown pane_launches.delivery state: {raw}").into(),
            )
        })
    }
}

impl ToSql for Delivery {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    fn contains_ident(text: &str, ident: &str) -> bool {
        let bytes = text.as_bytes();
        let mut offset = 0;
        while let Some(pos) = text[offset..].find(ident) {
            let start = offset + pos;
            let end = start + ident.len();
            offset = end;
            let prev_ident =
                start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
            let next_ident =
                end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
            if !prev_ident && !next_ident {
                return true;
            }
        }
        false
    }

    fn has_hardcoded_pane_launches_insert(text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        let Some(insert_pos) = lower.find("insert") else {
            return false;
        };
        let rest_lower = &lower[insert_pos..];
        let Some(table_pos) = rest_lower.find("pane_launches") else {
            return false;
        };
        let after_table_offset = insert_pos + table_pos + "pane_launches".len();
        let after_table = &text[after_table_offset..];
        let after_table_lower = &lower[after_table_offset..];
        let Some(cols_open) = after_table_lower.find('(') else {
            return false;
        };
        let Some(cols_close_rel) = after_table_lower[cols_open + 1..].find(')') else {
            return false;
        };
        let cols = &after_table_lower[cols_open + 1..cols_open + 1 + cols_close_rel];
        if !contains_ident(cols, "delivery") {
            return false;
        }
        let after_cols = cols_open + 1 + cols_close_rel + 1;
        let Some(values_rel) = after_table_lower[after_cols..].find("values") else {
            return false;
        };
        let after_values = &after_table[after_cols + values_rel + "values".len()..];
        let Some(val_open) = after_values.find('(') else {
            return false;
        };
        let mut depth = 0usize;
        let mut val_end = after_values.len();
        for (idx, ch) in after_values[val_open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        val_end = val_open + idx + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        let values_slice = &after_values[val_open..val_end];
        Delivery::ALL
            .iter()
            .any(|state| values_slice.contains(&format!("'{}'", state.as_str())))
    }

    fn has_hardcoded_delivery_sql(text: &str) -> bool {
        if text.contains("\"checkingScreen\"")
            || text.contains("'checkingScreen'")
            || text.contains("delivery.as_str()")
            || text.contains("delivery.as_deref()")
        {
            return true;
        }
        let bytes = text.as_bytes();
        let needle = "delivery";
        let mut offset = 0;
        while let Some(pos) = text[offset..].find(needle) {
            let start = offset + pos;
            let end = start + needle.len();
            offset = end;
            let prev_ident =
                start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
            let next_ident =
                end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
            if prev_ident || next_ident {
                continue;
            }
            let rest = text[end..].trim_start();
            for op in ["==", "<>", "!=", "="] {
                if let Some(after) = rest.strip_prefix(op) {
                    let rhs = after.trim_start();
                    if rhs.starts_with('\'') || rhs.starts_with('"') {
                        return true;
                    }
                }
            }
            let lower = rest.to_ascii_lowercase();
            let after_in = if let Some(after_not) = lower.strip_prefix("not")
                && after_not.chars().next().is_some_and(char::is_whitespace)
            {
                after_not.trim_start().strip_prefix("in")
            } else {
                lower.strip_prefix("in")
            };
            if let Some(after_in) = after_in
                && !after_in
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                && let Some(inside) = after_in.trim_start().strip_prefix('(')
                && inside.trim_start().starts_with('\'')
            {
                return true;
            }
        }
        false
    }

    #[test]
    fn delivery_all_lists_every_variant_once_and_round_trips_sqlite() -> anyhow::Result<()> {
        let mut seen = [false; Delivery::ALL.len()];
        let db = Connection::open_in_memory()?;
        db.execute("CREATE TABLE t(delivery TEXT NOT NULL)", [])?;
        for state in Delivery::ALL {
            let idx = match state {
                Delivery::Pending => 0,
                Delivery::Sending => 1,
                Delivery::Sent => 2,
                Delivery::Checking => 3,
                Delivery::CheckingScreen => 4,
                Delivery::Stopping => 5,
                Delivery::Failed => 6,
                Delivery::Complete => 7,
            };
            assert!(!seen[idx], "duplicate Delivery variant: {state:?}");
            seen[idx] = true;
            assert_eq!(Delivery::parse(state.as_str()), Some(state));
            db.execute("DELETE FROM t", [])?;
            db.execute("INSERT INTO t(delivery) VALUES(?)", [state])?;
            let read_back: Delivery = db.query_row("SELECT delivery FROM t", [], |r| r.get(0))?;
            assert_eq!(read_back, state);
        }
        assert!(seen.into_iter().all(|v| v));
        assert!(Delivery::parse("unknown").is_none());
        assert!(has_hardcoded_delivery_sql("if delivery == \"stopping\" {"));
        assert!(has_hardcoded_delivery_sql("WHERE delivery IN ('failed')"));
        assert!(!has_hardcoded_delivery_sql(
            "if delivery == Delivery::Stopping {"
        ));
        assert!(has_hardcoded_pane_launches_insert(
            "INSERT INTO pane_launches(pane,attempt,delivery) VALUES('pane:1',1,'complete')"
        ));
        assert!(has_hardcoded_pane_launches_insert(
            "INSERT INTO pane_launches(pane,delivery) VALUES(?1,'pending')"
        ));
        assert!(!has_hardcoded_pane_launches_insert(
            "INSERT INTO pane_launches(pane,attempt,delivery) VALUES(?1,1,?2)"
        ));
        assert!(!has_hardcoded_pane_launches_insert(
            "INSERT INTO pane_launches(pane,attempt,observed_model) VALUES(?1,1,'complete')"
        ));
        Ok(())
    }

    #[test]
    fn sql_in_sets_match_exhaustive_delivery_predicates() -> anyhow::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute(
            "CREATE TABLE pane_launches(pane TEXT PRIMARY KEY, delivery TEXT NOT NULL)",
            [],
        )?;
        for state in Delivery::ALL {
            db.execute(
                "INSERT INTO pane_launches(pane, delivery) VALUES(?1, ?2)",
                rusqlite::params![state.as_str(), state],
            )?;
        }
        type Predicate = fn(Delivery) -> bool;
        let checks: [(&str, Predicate); 10] = [
            ("is_launch_failed", Delivery::is_launch_failed),
            ("needs_launch_task", Delivery::needs_launch_task),
            ("is_active_launch", Delivery::is_active_launch),
            ("allows_relaunch", Delivery::allows_relaunch),
            ("is_before_first_sent", Delivery::is_before_first_sent),
            (
                "completes_on_watch_recovery",
                Delivery::completes_on_watch_recovery,
            ),
            ("accepts_dispatch", Delivery::accepts_dispatch),
            ("is_stop_cleanup_state", Delivery::is_stop_cleanup_state),
            ("finishes_on_clean_exit", Delivery::finishes_on_clean_exit),
            ("is_unfinished", Delivery::is_unfinished),
        ];
        for (name, predicate) in checks {
            let sql = format!(
                "SELECT delivery FROM pane_launches WHERE delivery IN {}",
                Delivery::sql_in(predicate)
            );
            let mut stmt = db.prepare(&sql)?;
            let actual: Vec<Delivery> = stmt
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let expected: Vec<Delivery> = Delivery::ALL
                .into_iter()
                .filter(|&state| predicate(state))
                .collect();
            assert!(!expected.is_empty(), "{name} must match at least one state");
            assert_eq!(
                actual, expected,
                "{name} SQL set drifted from Rust predicate"
            );
        }
        assert!(Delivery::has_failed_launch(
            &db,
            Delivery::CheckingScreen.as_str()
        )?);
        assert!(Delivery::has_failed_launch(
            &db,
            Delivery::Stopping.as_str()
        )?);
        assert!(Delivery::has_failed_launch(&db, Delivery::Failed.as_str())?);
        assert!(!Delivery::has_failed_launch(
            &db,
            Delivery::Pending.as_str()
        )?);
        Ok(())
    }

    #[test]
    fn control_sources_do_not_hardcode_delivery_sql_literals() -> anyhow::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/control");
        let mut files = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src/control.rs")];
        for entry in fs::read_dir(&root)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "rs")
                && path
                    .file_name()
                    .is_some_and(|name| name != "launch_delivery.rs")
            {
                files.push(path);
            }
        }
        files.sort();
        let mut violations = Vec::new();
        for path in files {
            let content = fs::read_to_string(&path)?;
            let lines: Vec<&str> = content.lines().collect();
            let rel = path
                .strip_prefix(env!("CARGO_MANIFEST_DIR"))
                .unwrap_or(&path)
                .display()
                .to_string();
            let mut file_violations = Vec::new();
            for (index, line) in lines.iter().enumerate() {
                let joined = if index + 1 < lines.len() {
                    format!("{line} {}", lines[index + 1].trim_start())
                } else {
                    (*line).to_owned()
                };
                let insert_window = if line.to_ascii_lowercase().contains("pane_launches") {
                    let end = (index + 6).min(lines.len());
                    Some(
                        lines[index..end]
                            .iter()
                            .map(|l| l.trim())
                            .collect::<Vec<_>>()
                            .join(" "),
                    )
                } else {
                    None
                };
                if has_hardcoded_delivery_sql(line)
                    || (!has_hardcoded_delivery_sql(lines.get(index + 1).copied().unwrap_or(""))
                        && has_hardcoded_delivery_sql(&joined))
                    || insert_window
                        .as_deref()
                        .is_some_and(has_hardcoded_pane_launches_insert)
                {
                    file_violations.push(format!("  {rel}:{}: {}", index + 1, line.trim()));
                }
            }
            let allowed_debt = usize::from(rel == "src/control/hot_switch.rs");
            if file_violations.len() > allowed_debt {
                violations.extend(file_violations);
            }
        }
        assert!(
            violations.is_empty(),
            "Hardcoded pane_launches.delivery values bypass launch::Delivery exhaustiveness checks:\n{}\nUse launch::Delivery with ToSql/FromSql, exhaustive match, Delivery::sql_in(...) or helpers.",
            violations.join("\n")
        );
        Ok(())
    }
}
