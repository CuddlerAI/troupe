use crate::control::Fault;
use pulldown_cmark::{Event, HeadingLevel, Parser, Tag, TagEnd};
use serde_json::json;
use std::collections::BTreeSet;

fn actions(markdown: &str) -> (BTreeSet<String>, Vec<String>) {
    let mut denied = BTreeSet::new();
    let mut allowed = Vec::new();
    let mut heading = String::new();
    let mut in_heading = false;
    let mut items = Vec::<String>::new();
    let mut quote_depth = 0;
    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::BlockQuote(_)) => quote_depth += 1,
            Event::End(TagEnd::BlockQuote(_)) => quote_depth -= 1,
            _ if quote_depth > 0 => {}
            Event::Start(Tag::Heading { level, .. }) => {
                heading.clear();
                in_heading = level == HeadingLevel::H2;
            }
            Event::End(TagEnd::Heading(_)) => in_heading = false,
            Event::Start(Tag::Item) => items.push(String::new()),
            Event::Text(s) | Event::Code(s) if in_heading => heading.push_str(&s),
            Event::Text(s) | Event::Code(s) => {
                if let Some(action) = items.last_mut() {
                    action.push_str(&s);
                }
            }
            Event::End(TagEnd::Item) => {
                if let Some(action) = items.pop() {
                    let action = action.trim().to_owned();
                    match heading.as_str() {
                        "Prohibited actions" => {
                            denied.insert(action);
                        }
                        "Allowed actions" => allowed.push(action),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    (denied, allowed)
}

pub fn compose(layers: &[&str]) -> Result<String, Fault> {
    let mut denied = BTreeSet::new();
    for text in layers {
        let (added, allowed) = actions(text);
        denied.extend(added);
        if let Some(rule) = allowed.iter().find(|rule| denied.contains(*rule)) {
            return Err(Fault {
                subject: None,
                code: 1001,
                message: format!("Cannot relax a prohibited action: {rule}"),
                data: Some(json!({"rule":rule})),
            });
        }
    }
    Ok(layers
        .iter()
        .copied()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n"))
}
