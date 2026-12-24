//! The `/delegate` screen: which models subagents may run on, all by picking.

use hadal_core::config::Route;

use super::*;
use crate::picker::Row;

/// Which page of the screen is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum View {
    #[default]
    List,
    /// Choosing what a new route is for.
    Add,
    /// Actions on one route.
    Route(String),
}

/// What the one-line text box is collecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Field {
    Name,
    /// The description of this route.
    Description(String),
}

/// Ready-made purposes, so adding a route needs no typing.
const PURPOSES: [(&str, &str); 3] = [
    ("fast", "cheap and quick: lookups, summaries, simple edits"),
    ("deep", "hard reasoning, architecture and debugging"),
    ("review", "a second opinion on finished changes"),
];

fn row(label: &str, detail: impl Into<String>, id: &str, current: bool) -> Row {
    Row::item(label, detail, (id.to_string(), String::new()), current)
}

impl App {
    pub(super) fn open_delegate(&mut self) {
        self.delegate_view = View::List;
        self.route_for = None;
        self.open_dialog(Dialog::Delegate, "");
        self.select_delegate("__add");
    }

    /// Move the highlight to the row with this id.
    fn select_delegate(&mut self, id: &str) {
        let rows = self.delegate_rows();
        self.dialog_index = rows
            .iter()
            .position(|r| r.route.as_ref().is_some_and(|(found, _)| found == id))
            .unwrap_or_else(|| crate::picker::first_selectable(&rows));
        self.dialog_scroll = 0;
    }

    fn show(&mut self, view: View, select: &str) {
        self.delegate_view = view;
        self.pending_delete = None;
        self.dialog = Dialog::Delegate;
        self.dialog_query.clear();
        self.select_delegate(select);
    }

    pub(super) fn delegate_title(&self) -> &'static str {
        match self.delegate_view {
            View::List => "Subagents",
            View::Add => "What is this model for?",
            View::Route(_) => "Edit route",
        }
    }

    pub(super) fn delegate_rows(&self) -> Vec<Row> {
        let cfg = &self.config.delegation;
        let mut out = Vec::new();
        match &self.delegate_view {
            View::List => {
                out.push(row(
                    "Delegation",
                    if cfg.enabled { "on" } else { "off" },
                    "__toggle",
                    false,
                ));
                out.push(row(
                    "Run at the same time",
                    format!("up to {}", cfg.max_parallel),
                    "__parallel",
                    false,
                ));
                out.push(Row::heading("Models subagents may use"));
                for (name, route) in &cfg.routes {
                    out.push(row(
                        name,
                        format!(
                            "{}/{}{}",
                            route.provider,
                            route.model,
                            if *name == cfg.default_route {
                                " · default"
                            } else {
                                ""
                            }
                        ),
                        name,
                        false,
                    ));
                }
                if cfg.routes.is_empty() {
                    out.push(Row::note("None yet: subagents use the chat's model"));
                }
                out.push(row(
                    "Add a model",
                    "pick a purpose, then a model",
                    "__add",
                    false,
                ));
            }
            View::Add => {
                for (name, purpose) in PURPOSES {
                    out.push(row(name, purpose, name, false));
                }
                out.push(row("Something else", "name it yourself", "__custom", false));
            }
            View::Route(name) => {
                let Some(route) = cfg.routes.get(name) else {
                    return vec![row("Back", "", "__back", false)];
                };
                out.push(Row::heading(name.clone()));
                if !route.description.is_empty() {
                    out.push(Row::note(route.description.clone()));
                }
                out.push(row(
                    "Change model",
                    format!("{}/{}", route.provider, route.model),
                    "__model",
                    false,
                ));
                out.push(row("Change what it is for", "", "__describe", false));
                let default = *name == cfg.default_route;
                out.push(row(
                    "Use when none is named",
                    if default { "yes" } else { "no" },
                    "__default",
                    default,
                ));
                let confirm = self.pending_delete.as_deref() == Some(name.as_str());
                out.push(row(
                    "Remove",
                    if confirm { "press Enter again" } else { "" },
                    "__remove",
                    false,
                ));
                out.push(row("Back", "", "__back", false));
            }
        }
        // Typing in the box narrows the list, as it does in the other pickers.
        let q = self.dialog_query.to_lowercase();
        if !q.is_empty() {
            out.retain(|r| {
                r.selectable()
                    && (r.label.to_lowercase().contains(&q) || r.detail.to_lowercase().contains(&q))
            });
            if out.is_empty() {
                out.push(Row::note("No results · clear search"));
            }
        }
        out
    }

    /// Enter or click on a row of the screen.
    pub(super) fn pick_delegate(&mut self) {
        let rows = self.delegate_rows();
        let Some((id, _)) = crate::picker::selected_route(&rows, self.dialog_index) else {
            return;
        };
        match self.delegate_view.clone() {
            View::List => match id.as_str() {
                "__toggle" => {
                    self.config.delegation.enabled ^= true;
                    self.save_delegation();
                }
                "__parallel" => {
                    let next = self.config.delegation.max_parallel * 2;
                    self.config.delegation.max_parallel = if next > 8 { 1 } else { next };
                    self.save_delegation();
                }
                "__add" => self.show(View::Add, "fast"),
                name => self.show(View::Route(name.to_string()), "__model"),
            },
            View::Add => {
                if id == "__custom" {
                    self.edit_route_text(Field::Name, "");
                } else {
                    let purpose = PURPOSES
                        .iter()
                        .find(|(name, _)| *name == id)
                        .map_or("", |(_, purpose)| *purpose);
                    self.pick_route_model(self.free_route_name(&id), purpose.to_string());
                }
            }
            View::Route(name) => match id.as_str() {
                "__model" => {
                    let purpose = self
                        .config
                        .delegation
                        .routes
                        .get(&name)
                        .map(|r| r.description.clone())
                        .unwrap_or_default();
                    self.pick_route_model(name, purpose);
                }
                "__describe" => {
                    let current = self
                        .config
                        .delegation
                        .routes
                        .get(&name)
                        .map(|r| r.description.clone())
                        .unwrap_or_default();
                    self.edit_route_text(Field::Description(name), &current);
                }
                "__default" => {
                    let cfg = &mut self.config.delegation;
                    if cfg.default_route == name {
                        cfg.default_route.clear();
                    } else {
                        cfg.default_route = name;
                    }
                    self.save_delegation();
                }
                "__remove" if self.pending_delete.as_deref() == Some(name.as_str()) => {
                    let cfg = &mut self.config.delegation;
                    cfg.routes.remove(&name);
                    if cfg.default_route == name {
                        cfg.default_route.clear();
                    }
                    self.save_delegation();
                    self.show(View::List, "__add");
                }
                "__remove" => self.pending_delete = Some(name),
                _ => self.show(View::List, &name),
            },
        }
    }

    /// `fast`, or `fast-2` when that is taken.
    fn free_route_name(&self, wanted: &str) -> String {
        let routes = &self.config.delegation.routes;
        std::iter::once(wanted.to_string())
            .chain((2..).map(|n| format!("{wanted}-{n}")))
            .find(|name| !routes.contains_key(name))
            .expect("an unused name")
    }

    /// Open the model picker; the choice becomes the route's model.
    fn pick_route_model(&mut self, name: String, purpose: String) {
        self.open_dialog(Dialog::Models, "");
        self.route_for = Some((name, purpose));
        let rows = self.model_rows();
        self.dialog_index = crate::picker::first_selectable(&rows);
    }

    pub(super) fn set_route_model(&mut self, provider: String, model: String) {
        let Some((name, description)) = self.route_for.take() else {
            return;
        };
        let described = !description.is_empty();
        self.config.delegation.routes.insert(
            name.clone(),
            Route {
                provider,
                model,
                description,
            },
        );
        self.save_delegation();
        if described {
            self.show(View::List, &name);
        } else {
            // The description is what the agent reads to choose this route.
            self.edit_route_text(Field::Description(name), "");
        }
    }

    fn edit_route_text(&mut self, field: Field, current: &str) {
        self.route_field = Some(field);
        self.dialog = Dialog::RouteText;
        self.dialog_query = current.to_string();
    }

    pub(super) fn route_text_prompt(&self) -> &'static str {
        match self.route_field {
            Some(Field::Name) => "name (one word) · ",
            _ => "what the agent should use it for · ",
        }
    }

    pub(super) fn submit_route_text(&mut self) {
        let text = self.dialog_query.trim().to_string();
        match self.route_field.take() {
            Some(Field::Name) => {
                let name = text.to_ascii_lowercase().replace(' ', "-");
                if valid_provider_id(&name) {
                    self.pick_route_model(self.free_route_name(&name), String::new());
                } else {
                    self.route_field = Some(Field::Name);
                }
            }
            Some(Field::Description(name)) => {
                if let Some(route) = self.config.delegation.routes.get_mut(&name) {
                    route.description = text;
                    self.save_delegation();
                }
                self.show(View::Route(name), "__back");
            }
            None => self.show(View::List, "__add"),
        }
    }

    /// Esc goes back one step before it closes anything.
    pub(super) fn escape_dialog(&mut self) {
        if matches!(self.dialog, Dialog::Mcp | Dialog::McpText) {
            self.escape_mcp();
        } else if self.dialog == Dialog::RouteText {
            self.route_field = None;
            self.show(View::List, "__add");
        } else if self.dialog == Dialog::Models && self.route_for.is_some() {
            self.route_for = None;
            self.show(View::List, "__add");
        } else if self.dialog == Dialog::Delegate && self.delegate_view != View::List {
            self.show(View::List, "__add");
        } else {
            self.close_dialog();
        }
    }

    fn save_delegation(&mut self) {
        if let Err(e) = self.config.save(&self.paths) {
            self.push("error", format!("could not save: {e}"));
        }
        let mut shared = self.agent.providers.config();
        shared.delegation = self.config.delegation.clone();
        self.agent.providers.set_config(shared);
    }
}
