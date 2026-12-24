use super::{BoardFile, Fault, ProjectId, State, approvals, current, field_error, grid};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use troupe_contract::project_board::{
    BoardTemplate, ProjectBoardState, TemplateConflict, TemplateWidget,
};

fn starts_with_local_path(word: &str) -> bool {
    let path = match word.as_bytes() {
        [b'-', option, ..] if option.is_ascii_alphabetic() => &word[2..],
        _ => word,
    };
    if let Some(unc) = path.strip_prefix(r"\\") {
        return unc.split_once(['\\', '/']).is_some_and(|(host, share)| {
            !host.is_empty() && !share.is_empty() && !share.starts_with(['\\', '/'])
        });
    }
    path.starts_with("~/")
        || (path.starts_with('/') && !path.trim_start_matches('/').is_empty())
        || matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

fn contains_local_path(text: &str) -> bool {
    text.split(|ch: char| ch.is_whitespace() || "'\"`;|()[]{}<>,".contains(ch))
        .any(|mut word| {
            loop {
                let (prefix, tail) = word.split_at(word.find([':', '=']).unwrap_or(word.len()));
                if tail.starts_with("://") && url::Url::parse(word).is_ok() {
                    return prefix.eq_ignore_ascii_case("file");
                }
                if starts_with_local_path(word)
                    || !crate::config::absolute_path_spans(prefix).is_empty()
                {
                    return true;
                }
                let Some(rest) = tail.get(1..) else {
                    return false;
                };
                word = rest;
            }
        })
}

fn portable_text(text: &mut String, repository: Option<&Path>, executable: bool) {
    if !contains_local_path(text) {
        return;
    }
    let (prefix, value) = text
        .split_once('=')
        .filter(|(key, _)| {
            key.starts_with('-') && key.bytes().all(|b| b == b'-' || b.is_ascii_alphanumeric())
        })
        .map_or(("", text.as_str()), |(key, value)| {
            (&text[..key.len() + 1], value)
        });
    let path = Path::new(value);
    let relative = repository
        .filter(|root| root.is_absolute())
        .and_then(|root| path.strip_prefix(root).ok())
        .filter(|relative| {
            !relative
                .components()
                .any(|part| part == std::path::Component::ParentDir)
        });
    let replacement = if let Some(relative) = relative {
        let relative = relative.to_string_lossy();
        if relative.is_empty() {
            ".".into()
        } else {
            format!("./{relative}")
        }
    } else if executable && path.is_absolute() {
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("<local-path>")
            .to_owned()
    } else {
        "<local-path>".into()
    };
    *text = if contains_local_path(&replacement) {
        format!("{prefix}<local-path>")
    } else {
        format!("{prefix}{replacement}")
    };
}

pub(super) fn export_template(
    state: &mut State,
    project: &ProjectId,
    id: Option<&str>,
) -> Result<BoardTemplate, Fault> {
    let (_, _, current) = current(state, project)?;
    let config = state.accepted.project(&project.0)?.config;
    let repository = crate::config::primary_repository(&config).map(|repo| Path::new(&repo.path));
    let mut collected: BTreeMap<_, _> = current
        .custom_widgets
        .into_iter()
        .map(|w| (w.id.clone(), w))
        .collect();
    let mut reserved: BTreeSet<_> = current.widgets.iter().map(|w| w.id.clone()).collect();
    let mut renamed = BTreeMap::new();
    let mut widgets = Vec::new();
    for mut display in current
        .widgets
        .into_iter()
        .filter(|w| !w.id.starts_with("builtin:") && id.is_none_or(|id| id == w.id))
    {
        if crate::board::contains_sensitive_value(&json!(&display)) {
            return Err(field_error("widget", "Custom Widget contains credentials"));
        }
        let definition = collected.remove(&display.id);
        if contains_local_path(&display.id) {
            let digest = troupe_contract::openrpc::canonical_sha256(&json!(&display.id));
            let mut alias = format!("widget-{digest}");
            if !reserved.insert(alias.clone()) {
                alias = copy_name(&alias, '-', &mut reserved);
            }
            renamed.insert(display.id.clone(), alias.clone());
            display.id = alias;
        }
        portable_text(&mut display.title, repository, false);
        let widget = if let Some(mut widget) = definition {
            widget.id = display.id;
            widget.title = display.title;
            portable_text(&mut widget.collector.command, repository, true);
            for arg in &mut widget.collector.args {
                portable_text(arg, repository, false);
            }
            TemplateWidget::Collected(widget)
        } else {
            TemplateWidget::Display(display)
        };
        widgets.push(widget);
    }
    if id.is_some() && widgets.is_empty() {
        return Err(field_error("widgetId", "Select an existing custom Widget"));
    }
    let layout = id.is_none().then(|| {
        let mut tiles = current.layout;
        for tile in &mut tiles {
            if let Some(alias) = renamed.get(&tile.widget_id) {
                tile.widget_id.clone_from(alias);
            }
        }
        tiles
    });
    let template = BoardTemplate {
        schema_version: 1,
        widgets,
        layout,
    };
    check_credentials(&template)?;
    Ok(template)
}

pub(super) fn check_credentials(template: &BoardTemplate) -> Result<(), Fault> {
    if crate::board::contains_sensitive_value(&json!(template)) {
        return Err(field_error(
            "template",
            "Remove credentials before sharing this template",
        ));
    }
    Ok(())
}

fn copy_name(name: &str, separator: char, reserved: &mut BTreeSet<String>) -> String {
    let base = format!("{name}{separator}copy");
    let mut candidate = base.clone();
    for suffix in 2.. {
        if reserved.insert(candidate.clone()) {
            return candidate;
        }
        candidate = format!("{base}{separator}{suffix}");
    }
    unreachable!()
}

pub(super) fn merge(
    board: &mut BoardFile,
    project: &super::Project,
    current: &ProjectBoardState,
    template: BoardTemplate,
    policy: TemplateConflict,
    revision: u64,
) -> Result<(bool, BTreeSet<String>), Fault> {
    if template.schema_version != 1 {
        return Err(field_error(
            "template.schemaVersion",
            "Expected template version 1",
        ));
    }
    check_credentials(&template)?;
    let existing: BTreeSet<_> = current.widgets.iter().map(|w| w.id.as_str()).collect();
    let mut reserved: BTreeSet<_> = template.widgets.iter().map(|w| w.id().to_owned()).collect();
    if reserved.len() != template.widgets.len() {
        return Err(field_error("template.widgets", "Duplicate Widget ID"));
    }
    reserved.extend(existing.iter().map(|id| id.to_string()));
    let mut titles = current
        .widgets
        .iter()
        .map(|w| w.title.clone())
        .chain(template.widgets.iter().map(|w| w.title().to_owned()))
        .collect();
    let mut reset = BTreeSet::new();
    let mut changed = false;
    let mut targets = BTreeMap::new();
    for mut widget in template.widgets {
        match &mut widget {
            TemplateWidget::Collected(w) => approvals::normalize(w)?,
            TemplateWidget::Display(w) => {
                if w.id.trim().is_empty() || w.id.starts_with("builtin:") || w.modes.is_empty() {
                    return Err(field_error(
                        "template.widgets",
                        "Expected a custom Widget ID and display modes",
                    ));
                }
            }
        }
        let source = widget.id().to_owned();
        if existing.contains(source.as_str()) {
            match policy {
                TemplateConflict::Skip => {
                    targets.insert(source, None);
                    continue;
                }
                TemplateConflict::Copy => {
                    let (id, title) = widget.id_and_title_mut();
                    *id = copy_name(&source, '-', &mut reserved);
                    let name = if title.trim().is_empty() {
                        "Widget"
                    } else {
                        title.trim_end()
                    };
                    *title = copy_name(name, ' ', &mut titles);
                }
                TemplateConflict::Overwrite => {}
            }
        }
        let id = widget.id().to_owned();
        match widget {
            TemplateWidget::Collected(w) => {
                board.store_widget(&id, &w.modes, json!(&w), revision);
                reset.insert(id.clone());
            }
            TemplateWidget::Display(w) => board.store_widget(&id, &w.modes, json!(&w), revision),
        }
        changed = true;
        board.widget_generations.insert(id.clone(), revision);
        targets.insert(source, Some(id));
    }
    let widgets = grid::widgets(board, project)?;
    let mut placed = BTreeSet::new();
    for mut tile in template.layout.unwrap_or_default() {
        if !placed.insert(tile.widget_id.clone()) {
            return Err(field_error("template.layout", "Duplicate Widget placement"));
        }
        match targets.get(&tile.widget_id) {
            Some(Some(target)) => tile.widget_id.clone_from(target),
            Some(None) => continue,
            None if (grid::is_optional_builtin(&tile.widget_id)
                || matches!(
                    tile.widget_id.as_str(),
                    super::CI | super::FIRST_PASS | super::CADENCE | super::ISSUES
                ))
                && !existing.contains(tile.widget_id.as_str()) =>
            {
                continue;
            }
            None if tile.widget_id.starts_with("builtin:") => {}
            None => return Err(field_error("template.layout", "Missing Widget definition")),
        }
        grid::validate(&widgets, std::slice::from_ref(&tile))?;
        if board.layout.iter().any(|p| p.widget_id == tile.widget_id) {
            continue;
        }
        board.dismissed_builtins.remove(&tile.widget_id);
        if grid::overlaps(&board.layout, &tile) {
            grid::place_sized(
                &mut board.layout,
                &tile.widget_id,
                tile.mode,
                tile.w,
                tile.h,
            )?;
        } else {
            board.layout.push(tile);
        }
        board.layout_initialized = true;
        changed = true;
    }
    Ok((changed, reset))
}
