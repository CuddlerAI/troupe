use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Transaction, params};
use serde_json::Value;
use troupe_contract::ids::{PaneId, SessionId, ShortId};

pub const SCHEMA: &str = "
CREATE TABLE doc_owners(
    id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, owner TEXT NOT NULL,
    short TEXT UNIQUE, UNIQUE(kind,owner));
CREATE TABLE doc_routes(
    short TEXT NOT NULL, machine TEXT NOT NULL, token TEXT,
    hook_seq INTEGER NOT NULL DEFAULT 0, command_seq INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(short,machine));
CREATE TABLE doc_reports(
    short TEXT NOT NULL, seq INTEGER NOT NULL, kind TEXT NOT NULL, data TEXT NOT NULL,
    PRIMARY KEY(short,seq));";

pub enum Owner<'a> {
    Pane(&'a PaneId),
    Manager(&'a SessionId),
}

pub fn allocate(tx: &Transaction<'_>, owner: Owner<'_>) -> Result<ShortId> {
    let (kind, owner) = match owner {
        Owner::Pane(id) => ("pane", &id.0),
        Owner::Manager(id) => ("session", &id.0),
    };
    tx.execute("INSERT INTO doc_owners(kind,owner) SELECT ?1,?2 WHERE NOT EXISTS (SELECT 1 FROM doc_owners WHERE kind=?1 AND owner=?2)",params![kind,owner])?;
    let (id, existing): (u64, Option<String>) = tx.query_row(
        "SELECT id,short FROM doc_owners WHERE kind=? AND owner=?",
        params![kind, owner],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if let Some(short) = existing {
        return Ok(ShortId(short));
    }
    ensure!(id < 1 << 40, "Pane short IDs exhausted");
    let mut n = id;
    let mut chars = Vec::new();
    while n > 0 {
        chars.push(b"abcdefghijklmnopqrstuvwxyz234567"[(n % 32) as usize]);
        n /= 32;
    }
    chars.reverse();
    let short = String::from_utf8(chars)?;
    tx.execute(
        "UPDATE doc_owners SET short=? WHERE id=?",
        params![short, id],
    )?;
    Ok(ShortId(short))
}

pub fn random_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| anyhow::anyhow!("get random launch/request id: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn launch(
    tx: &Transaction<'_>,
    short: &ShortId,
    on: Option<&str>,
) -> Result<[(&'static str, String); 3]> {
    let launch = prepare_launch(tx, short)?;
    launch.activate(tx, on)?;
    Ok(launch.environment())
}

pub struct PreparedLaunch {
    short: ShortId,
    generation: u64,
    token: String,
    control_id: String,
}

pub fn prepare_launch(db: &Connection, short: &ShortId) -> Result<PreparedLaunch> {
    let (generation, control_id): (u64, String) = db
        .query_row(
            "SELECT generation+1,(SELECT id FROM control_identity) FROM doc_owners WHERE short=?",
            [&short.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .context("prepare doc owner's launch generation")?;
    Ok(PreparedLaunch {
        short: short.clone(),
        generation,
        token: format!("{generation:016x}.{}", random_id()?),
        control_id,
    })
}

impl PreparedLaunch {
    pub fn environment(&self) -> [(&'static str, String); 3] {
        [
            ("TROUPE_PANE", self.short.0.clone()),
            ("TROUPE_TOKEN", self.token.clone()),
            ("TROUPE_CONTROL_ID", self.control_id.clone()),
        ]
    }

    pub fn activate(&self, tx: &Transaction<'_>, on: Option<&str>) -> Result<()> {
        let Self {
            short,
            generation,
            token,
            control_id,
        } = self;
        ensure!(
            tx.execute(
                "UPDATE doc_owners SET generation=? WHERE short=? AND generation=?",
                params![generation, short.0, generation - 1],
            )? == 1,
            "Manager launch changed"
        );
        tx.execute(
            "DELETE FROM doc_routes WHERE short=? AND control_id=''",
            [&short.0],
        )?;
        tx.execute(
            "UPDATE doc_routes SET token=NULL,retired_through=?
             WHERE short=? AND machine<>? AND token IS NOT NULL",
            params![generation - 1, short.0, on.unwrap_or("")],
        )?;
        tx.execute(
            "INSERT INTO doc_routes(short,machine,token,control_id) VALUES(?,?,?,?)
             ON CONFLICT(short,machine) DO UPDATE SET token=excluded.token,control_id=excluded.control_id,
             retired_through=NULL,hook_seq=0,command_seq=0",
            params![short.0, on.unwrap_or(""), token, control_id],
        )?;
        tx.execute("DELETE FROM doc_reports WHERE short=?", [&short.0])?;
        Ok(())
    }
}

pub fn retire(tx: &Transaction<'_>, short: &ShortId) -> Result<()> {
    tx.execute(
        "UPDATE doc_routes SET token=NULL,retired_through=(SELECT generation FROM doc_owners WHERE short=?1)
         WHERE short=?1 AND token IS NOT NULL",
        [&short.0],
    )?;
    tx.execute("DELETE FROM doc_reports WHERE short=?", [&short.0])?;
    Ok(())
}

pub fn remove(tx: &Transaction<'_>, short: &ShortId) -> Result<()> {
    retire(tx, short)?;
    tx.execute("DELETE FROM doc_owners WHERE short=?", [&short.0])?;
    Ok(())
}

pub struct Report {
    pub seq: u64,
    pub kind: String,
    pub data: Value,
}
pub fn reports(db: &Connection, short: &ShortId) -> Result<Vec<Report>> {
    let mut stmt =
        db.prepare("SELECT seq,kind,data FROM doc_reports WHERE short=? ORDER BY seq")?;
    let mut rows = stmt.query([&short.0])?;
    let mut reports = Vec::new();
    while let Some(row) = rows.next()? {
        reports.push(Report {
            seq: row.get(0)?,
            kind: row.get(1)?,
            data: serde_json::from_str(&row.get::<_, String>(2)?)
                .context("invalid stored report")?,
        });
    }
    Ok(reports)
}
