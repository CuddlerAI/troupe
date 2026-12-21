use super::{BoardFile, Fault, field_error};
use crate::project_collect::{
    CHURN, DEBT_OVERVIEW, DEBT_TREND, HEATMAP, LOCALITY, PROTOCOL_TRACE,
    hosting::{CADENCE, CI, FIRST_PASS, ISSUES},
    is_optional_troupe_builtin,
};
use serde::Deserialize;
use std::collections::BTreeSet;
use troupe_contract::domain::Project;
use troupe_contract::project_board::{
    BoardPlacement, BoardWidget, CustomWidget as Definition, WidgetMode,
};

pub(super) struct OptionalBuiltin {
    pub id: &'static str,
    pub title: &'static str,
    pub modes: &'static [WidgetMode],
    pub default_pinned: bool,
}

pub(super) const OPTIONAL_BUILTINS: [OptionalBuiltin; 3] = [
    OptionalBuiltin {
        id: DEBT_OVERVIEW,
        title: "Debt overview",
        modes: &[WidgetMode::Progress, WidgetMode::Table, WidgetMode::Kpi],
        default_pinned: true,
    },
    OptionalBuiltin {
        id: DEBT_TREND,
        title: "Debt trend",
        modes: &[WidgetMode::Line, WidgetMode::Bar, WidgetMode::Table],
        default_pinned: true,
    },
    OptionalBuiltin {
        id: PROTOCOL_TRACE,
        title: "Protocol docs & traceability",
        modes: &[WidgetMode::Progress, WidgetMode::Kpi, WidgetMode::Table],
        default_pinned: false,
    },
];

pub(super) fn is_optional_builtin(id: &str) -> bool {
    is_optional_troupe_builtin(id)
}

pub(super) fn initial_layout() -> Vec<BoardPlacement> {
    [
        (HEATMAP, WidgetMode::Heatmap, 0),
        (LOCALITY, WidgetMode::Line, 2),
    ]
    .into_iter()
    .map(|(id, mode, x)| BoardPlacement {
        widget_id: id.to_owned(),
        mode,
        x,
        y: 0,
        w: 2,
        h: 2,
    })
    .collect()
}

pub(super) fn add_hosting_defaults(layout: &mut Vec<BoardPlacement>) -> Result<(), Fault> {
    for (id, mode) in [
        (CI, WidgetMode::Kpi),
        (FIRST_PASS, WidgetMode::Line),
        (CADENCE, WidgetMode::Kpi),
    ] {
        place_sized(layout, id, mode, 1, 1)?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct CustomWidget {
    id: String,
    title: String,
    modes: Option<Vec<WidgetMode>>,
}

fn resolve_title<'a>(board: &'a BoardFile, id: &str, default_title: &'a str) -> String {
    board
        .builtin_overrides
        .get(id)
        .and_then(|settings| settings.get("title"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or(default_title)
        .to_owned()
}

pub(super) fn widgets(board: &BoardFile, project: &Project) -> Result<Vec<BoardWidget>, Fault> {
    use WidgetMode::{Bar, Heatmap, Kpi, Line, Table};
    let mut definitions = vec![
        (HEATMAP, "Module heatmap", vec![Heatmap, Table]),
        (LOCALITY, "Change locality", vec![Line, Bar, Kpi, Table]),
        (CHURN, "Top 10 churn files", vec![Table, Bar]),
    ];
    if super::hosted(project) {
        definitions.extend([
            (CI, "CI health", vec![Kpi, Line, Bar, Table]),
            (
                FIRST_PASS,
                "PR first-pass rate",
                vec![Line, Bar, Kpi, Table],
            ),
            (CADENCE, "PR merge cadence", vec![Kpi, Bar, Line, Table]),
        ]);
        if super::include_issues(project) {
            definitions.push((ISSUES, "Open issues", vec![Kpi]));
        }
    }
    let mut widgets = Vec::new();
    for (id, title, modes) in definitions {
        widgets.push(BoardWidget {
            id: id.to_owned(),
            title: resolve_title(board, id, title),
            modes,
        });
    }
    for builtin in &OPTIONAL_BUILTINS {
        if !board.detected_builtins.contains(builtin.id) {
            continue;
        }
        widgets.push(BoardWidget {
            id: builtin.id.to_owned(),
            title: resolve_title(board, builtin.id, builtin.title),
            modes: builtin.modes.to_vec(),
        });
    }
    let mut ids: BTreeSet<_> = widgets.iter().map(|widget| widget.id.clone()).collect();
    for raw in &board.custom_widgets {
        let widget: CustomWidget = serde_json::from_value(raw.clone())
            .map_err(|error| Fault::invalid(format!("Invalid custom Widget: {error}")))?;
        let modes = widget.modes.unwrap_or_else(|| vec![Kpi]);
        if widget.id.trim().is_empty()
            || widget.id.starts_with("builtin:")
            || !ids.insert(widget.id.clone())
            || modes.is_empty()
        {
            return Err(Fault::invalid(format!(
                "Invalid custom Widget ID or modes: {}",
                widget.id
            )));
        }
        widgets.push(BoardWidget {
            id: widget.id,
            title: widget.title,
            modes,
        });
    }
    Ok(widgets)
}

fn occupied(p: &BoardPlacement) -> impl Iterator<Item = (u64, u8)> {
    (u64::from(p.y)..u64::from(p.y) + u64::from(p.h))
        .flat_map(move |y| (p.x..p.x + p.w).map(move |x| (y, x)))
}

pub(super) fn validate(widgets: &[BoardWidget], layout: &[BoardPlacement]) -> Result<(), Fault> {
    let mut placed = BTreeSet::new();
    let mut cells = BTreeSet::new();
    for (index, p) in layout.iter().enumerate() {
        let invalid =
            |field: &str, reason: &str| field_error(&format!("layout[{index}].{field}"), reason);
        if !(1..=4).contains(&p.w) {
            return Err(invalid("w", "Width must be between 1 and 4"));
        }
        if !(1..=2).contains(&p.h) {
            return Err(invalid("h", "Height must be between 1 and 2"));
        }
        if p.x > 4 - p.w {
            return Err(invalid("x", "Widget exceeds grid width"));
        }
        if !placed.insert(&p.widget_id) {
            return Err(invalid("widgetId", "Duplicate Widget placement"));
        }
        let widget = widgets
            .iter()
            .find(|w| w.id == p.widget_id)
            .ok_or_else(|| invalid("widgetId", "Unknown Widget"))?;
        if !widget.modes.contains(&p.mode) {
            return Err(invalid("mode", "Unsupported Widget mode"));
        }
        if occupied(p).any(|cell| !cells.insert(cell)) {
            return Err(invalid("x", "Widget overlaps another placement"));
        }
    }
    Ok(())
}

pub(super) fn place_sized(
    layout: &mut Vec<BoardPlacement>,
    widget_id: &str,
    mode: WidgetMode,
    w: u8,
    h: u8,
) -> Result<(), Fault> {
    let cells: BTreeSet<_> = layout.iter().flat_map(occupied).collect();
    let (y, x) = (0..=u32::MAX)
        .find_map(|y| {
            (0..=4 - w).find_map(|x| {
                let candidate = BoardPlacement {
                    widget_id: widget_id.to_owned(),
                    mode,
                    x,
                    y,
                    w,
                    h,
                };
                occupied(&candidate)
                    .all(|cell| !cells.contains(&cell))
                    .then_some((y, x))
            })
        })
        .ok_or_else(|| Fault::invalid("No free space on the Project board".into()))?;
    layout.push(BoardPlacement {
        widget_id: widget_id.to_owned(),
        mode,
        x,
        y,
        w,
        h,
    });
    Ok(())
}

pub(super) fn pin(
    layout: &mut Vec<BoardPlacement>,
    widget: &BoardWidget,
    pinned: bool,
) -> Result<(), Fault> {
    if let Some(i) = layout.iter().position(|p| p.widget_id == widget.id) {
        if !pinned {
            layout.remove(i);
        }
    } else if pinned {
        place_sized(layout, &widget.id, widget.modes[0], 1, 1)?;
    }
    Ok(())
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Placement {
    x: Option<u8>,
    y: Option<u32>,
    w: Option<u8>,
    h: Option<u8>,
    mode: Option<WidgetMode>,
}

impl Placement {
    pub(super) fn apply(
        &self,
        layout: &mut Vec<BoardPlacement>,
        widget: &Definition,
    ) -> Result<(), Fault> {
        let previous = layout.iter().find(|p| p.widget_id == widget.id);
        let w = self.w.or(previous.map(|p| p.w)).unwrap_or(1);
        let h = self.h.or(previous.map(|p| p.h)).unwrap_or(1);
        if !(1..=4).contains(&w) {
            return Err(field_error(
                "widget.placement.w",
                "Width must be between 1 and 4",
            ));
        }
        if !(1..=2).contains(&h) {
            return Err(field_error(
                "widget.placement.h",
                "Height must be between 1 and 2",
            ));
        }
        let mode = self
            .mode
            .or(previous.map(|p| p.mode))
            .unwrap_or(widget.modes[0]);
        if !widget.modes.contains(&mode) {
            return Err(field_error(
                "widget.placement.mode",
                "Unsupported Widget mode",
            ));
        }
        let position = match (self.x, self.y) {
            (Some(x), Some(y)) if x <= 4 - w => Some((x, y)),
            (Some(_), Some(_)) => {
                return Err(field_error(
                    "widget.placement.x",
                    "Widget exceeds grid width",
                ));
            }
            (None, None) if self.w.is_none() && self.h.is_none() => previous.map(|p| (p.x, p.y)),
            (None, None) => None,
            _ => return Err(field_error("widget.placement", "Specify both x and y")),
        };
        layout.retain(|p| p.widget_id != widget.id);
        let (x, y) = match position {
            Some(position) => position,
            None => return place_sized(layout, &widget.id, mode, w, h),
        };
        let placed = BoardPlacement {
            widget_id: widget.id.clone(),
            mode,
            x,
            y,
            w,
            h,
        };
        if overlaps(layout, &placed) {
            return Err(field_error(
                "widget.placement",
                "Widget overlaps another placement",
            ));
        }
        layout.push(placed);
        Ok(())
    }
}

pub(super) fn overlaps(layout: &[BoardPlacement], placed: &BoardPlacement) -> bool {
    layout.iter().any(|p| {
        p.x < placed.x + placed.w
            && placed.x < p.x + p.w
            && u64::from(p.y) < u64::from(placed.y) + u64::from(placed.h)
            && u64::from(placed.y) < u64::from(p.y) + u64::from(p.h)
    })
}
