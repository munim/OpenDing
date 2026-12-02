//! Two-stage search engine (`QuickFind` and `ContinueSearch`) and scoped
//! Command Palette tabs for `opending-core`.
//!
//! - **Stage 1 (`QuickFind`)**: matches active task, project, area, and heading
//!   titles, tag names, built-in views, and command palette actions with prefix
//!   and fuzzy scoring. Excludes notes, checklists, Logbook history, and Trash.
//! - **Stage 2 (`ContinueSearch` / `DeepSearch`)**: expands search into task
//!   and project notes, checklist item text, and Logbook history.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::{AreaId, ChecklistItemId, HeadingId, ProjectId, TagId, TaskId};
use crate::query::visibility::{
    CompiledTagFilter, build_archived_heading_set, is_in_archived_heading_from_set,
};
use crate::reducer::WorkspaceState;
use crate::wire::SearchMode;

/// Scoped Command Palette tab restricting which result kinds are returned.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandPaletteTab {
    /// All matching results across views, containers, tasks, tags, and commands.
    #[default]
    All,
    /// Built-in views, Areas, Projects, and active Headings only.
    ListsAndProjects,
    /// Tasks (To-Dos) only.
    Todos,
    /// Tags only.
    Tags,
    /// Executable Command Palette actions only.
    Commands,
}

/// Built-in navigation view selectable from Quick Find and the Command Palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuiltInView {
    /// Inbox view.
    Inbox,
    /// Today view.
    Today,
    /// Upcoming view.
    Upcoming,
    /// Anytime view.
    Anytime,
    /// Someday view.
    Someday,
    /// Logbook view.
    Logbook,
    /// Trash view.
    Trash,
    /// Tomorrow special view.
    Tomorrow,
    /// Deadlines special view.
    Deadlines,
    /// Repeating special view.
    Repeating,
    /// All Projects special view.
    AllProjects,
    /// Logged Projects special view.
    LoggedProjects,
}

impl BuiltInView {
    /// All built-in views in canonical display order.
    pub const ALL: [Self; 12] = [
        Self::Inbox,
        Self::Today,
        Self::Upcoming,
        Self::Anytime,
        Self::Someday,
        Self::Logbook,
        Self::Trash,
        Self::Tomorrow,
        Self::Deadlines,
        Self::Repeating,
        Self::AllProjects,
        Self::LoggedProjects,
    ];

    /// Human-readable display title of this built-in view.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Inbox => "Inbox",
            Self::Today => "Today",
            Self::Upcoming => "Upcoming",
            Self::Anytime => "Anytime",
            Self::Someday => "Someday",
            Self::Logbook => "Logbook",
            Self::Trash => "Trash",
            Self::Tomorrow => "Tomorrow",
            Self::Deadlines => "Deadlines",
            Self::Repeating => "Repeating",
            Self::AllProjects => "All Projects",
            Self::LoggedProjects => "Logged Projects",
        }
    }
}

/// Built-in Command Palette action entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PaletteCommand {
    /// Stable command identifier (e.g. `"new_todo"`).
    pub id: &'static str,
    /// Display title shown in the Command Palette.
    pub title: &'static str,
    /// Optional search alias keywords.
    pub keywords: &'static [&'static str],
}

/// Default Command Palette actions indexed in Stage 1 (`All` and `Commands` tabs).
pub const DEFAULT_PALETTE_COMMANDS: &[PaletteCommand] = &[
    PaletteCommand {
        id: "new_todo",
        title: "New To-Do",
        keywords: &["create", "add", "task"],
    },
    PaletteCommand {
        id: "new_project",
        title: "New Project",
        keywords: &["create", "add"],
    },
    PaletteCommand {
        id: "new_area",
        title: "New Area",
        keywords: &["create", "add"],
    },
    PaletteCommand {
        id: "new_heading",
        title: "New Heading",
        keywords: &["section", "project"],
    },
    PaletteCommand {
        id: "quick_entry",
        title: "Quick Entry",
        keywords: &["capture", "inbox"],
    },
    PaletteCommand {
        id: "log_completed",
        title: "Log Completed",
        keywords: &["archive", "logbook"],
    },
    PaletteCommand {
        id: "empty_trash",
        title: "Empty Trash",
        keywords: &["purge", "delete"],
    },
    PaletteCommand {
        id: "toggle_today_grouping",
        title: "Group Today by Project",
        keywords: &["today", "view", "flat"],
    },
    PaletteCommand {
        id: "continue_search",
        title: "Continue Search",
        keywords: &["deep", "notes", "logbook", "checklist"],
    },
    PaletteCommand {
        id: "manage_tags",
        title: "Manage Tags",
        keywords: &["labels", "shortcuts"],
    },
];

/// Field or corpus where a search hit matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum MatchSource {
    /// Matched item title (Task, Project, Area, or Heading).
    Title,
    /// Matched Markdown notes body (Stage 2 only).
    Notes,
    /// Matched checklist item text (Stage 2 only).
    ChecklistItem {
        /// Matching checklist item identifier.
        item_id: ChecklistItemId,
    },
    /// Matched an archived Logbook item (Stage 2 only).
    Logbook,
    /// Matched a tag name.
    TagName,
    /// Matched a built-in view name.
    BuiltInView,
    /// Matched a Command Palette action.
    Command,
}

/// Entity or action kind referenced by a [`SearchHit`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SearchHitKind {
    /// Task match.
    Task {
        /// Matched task identifier.
        task_id: TaskId,
    },
    /// Project match.
    Project {
        /// Matched project identifier.
        project_id: ProjectId,
    },
    /// Area match.
    Area {
        /// Matched area identifier.
        area_id: AreaId,
    },
    /// Heading match inside a Project.
    Heading {
        /// Matched heading identifier.
        heading_id: HeadingId,
        /// Owning project identifier.
        project_id: ProjectId,
    },
    /// Tag match.
    Tag {
        /// Matched tag identifier.
        tag_id: TagId,
    },
    /// Built-in navigation view match.
    BuiltInView {
        /// Matched view.
        view: BuiltInView,
    },
    /// Command Palette action match.
    Command {
        /// Stable command identifier.
        command_id: String,
    },
}

/// Ranked result entry emitted by [`search`], [`quick_find`], or [`continue_search`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    /// Target entity, view, or command.
    pub kind: SearchHitKind,
    /// Display title of the hit.
    pub title: String,
    /// Relevance score (higher is better).
    pub score: u32,
    /// Which field or stage corpus matched.
    pub match_source: MatchSource,
    /// Whether the matched task or project is archived in Logbook.
    pub is_logged: bool,
    /// Optional matching excerpt (populated for Stage 2 notes/checklist matches).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

/// Search request for Stage 1 (`QuickFind`) or Stage 2 (`DeepSearch` / `ContinueSearch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchQuery {
    /// Free-text search query (trimmed; empty returns no text matches unless `tag_filter` is set).
    pub text: String,
    /// Stage 1 (`QuickFind`) vs Stage 2 (`DeepSearch` / Continue Search).
    pub mode: SearchMode,
    /// Scoped Command Palette tab.
    #[serde(default)]
    pub tab: CommandPaletteTab,
    /// Whether to include archived Logbook items (ignored when `mode == SearchMode::QuickFind`).
    #[serde(default)]
    pub include_logbook: bool,
    /// Optional multi-tag AND filter applied to tasks and projects.
    #[serde(default)]
    pub tag_filter: Vec<TagId>,
    /// Optional maximum number of hits returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

impl SearchQuery {
    /// Constructs a Stage 1 (`QuickFind`) query.
    #[must_use]
    pub fn quick_find(text: impl Into<String>, tab: CommandPaletteTab) -> Self {
        Self {
            text: text.into(),
            mode: SearchMode::QuickFind,
            tab,
            include_logbook: false,
            tag_filter: Vec::new(),
            limit: None,
        }
    }

    /// Constructs a Stage 2 (`ContinueSearch` / `DeepSearch`) query including Logbook history.
    #[must_use]
    pub fn continue_search(text: impl Into<String>, tab: CommandPaletteTab) -> Self {
        Self {
            text: text.into(),
            mode: SearchMode::DeepSearch,
            tab,
            include_logbook: true,
            tag_filter: Vec::new(),
            limit: None,
        }
    }

    /// Attaches a multi-tag AND filter.
    #[must_use]
    pub fn with_tags(mut self, tag_filter: Vec<TagId>) -> Self {
        self.tag_filter = tag_filter;
        self
    }

    /// Sets whether Logbook items are searched in `DeepSearch` mode.
    #[must_use]
    pub fn with_include_logbook(mut self, include: bool) -> Self {
        self.include_logbook = include;
        self
    }

    /// Caps the maximum number of returned hits.
    #[must_use]
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }
}

/// Ranked results returned by the two-stage search engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResults {
    /// Mode used to evaluate the query.
    pub mode: SearchMode,
    /// Active Command Palette tab filter.
    pub tab: CommandPaletteTab,
    /// Ranked hits ordered by descending score with deterministic tie-breaking.
    pub hits: Vec<SearchHit>,
    /// `true` when in Stage 1 (`QuickFind`) with a non-empty query so the UI can offer "Continue Search".
    pub can_continue_search: bool,
}

impl SearchResults {
    /// Returns matched task IDs in rank order.
    #[must_use]
    pub fn matched_task_ids(&self) -> Vec<TaskId> {
        self.hits
            .iter()
            .filter_map(|h| match h.kind {
                SearchHitKind::Task { task_id } => Some(task_id),
                _ => None,
            })
            .collect()
    }

    /// Returns matched project IDs in rank order.
    #[must_use]
    pub fn matched_project_ids(&self) -> Vec<ProjectId> {
        self.hits
            .iter()
            .filter_map(|h| match h.kind {
                SearchHitKind::Project { project_id } => Some(project_id),
                _ => None,
            })
            .collect()
    }

    /// Returns matched tag IDs in rank order.
    #[must_use]
    pub fn matched_tag_ids(&self) -> Vec<TagId> {
        self.hits
            .iter()
            .filter_map(|h| match h.kind {
                SearchHitKind::Tag { tag_id } => Some(tag_id),
                _ => None,
            })
            .collect()
    }

    /// Returns matched area IDs in rank order.
    #[must_use]
    pub fn matched_area_ids(&self) -> Vec<AreaId> {
        self.hits
            .iter()
            .filter_map(|h| match h.kind {
                SearchHitKind::Area { area_id } => Some(area_id),
                _ => None,
            })
            .collect()
    }

    /// Returns matched heading IDs in rank order.
    #[must_use]
    pub fn matched_heading_ids(&self) -> Vec<HeadingId> {
        self.hits
            .iter()
            .filter_map(|h| match h.kind {
                SearchHitKind::Heading { heading_id, .. } => Some(heading_id),
                _ => None,
            })
            .collect()
    }

    /// Returns matched built-in views in rank order.
    #[must_use]
    pub fn matched_views(&self) -> Vec<BuiltInView> {
        self.hits
            .iter()
            .filter_map(|h| match h.kind {
                SearchHitKind::BuiltInView { view } => Some(view),
                _ => None,
            })
            .collect()
    }

    /// Returns matched Command Palette command IDs in rank order.
    #[must_use]
    pub fn matched_command_ids(&self) -> Vec<&str> {
        self.hits
            .iter()
            .filter_map(|h| match &h.kind {
                SearchHitKind::Command { command_id } => Some(command_id.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// Convenience Stage 1 (`QuickFind`) entrypoint.
#[must_use]
pub fn quick_find(state: &WorkspaceState, text: &str, tab: CommandPaletteTab) -> SearchResults {
    search(state, &SearchQuery::quick_find(text, tab))
}

/// Convenience Stage 2 (`ContinueSearch` / `DeepSearch`) entrypoint including Logbook.
#[must_use]
pub fn continue_search(
    state: &WorkspaceState,
    text: &str,
    tab: CommandPaletteTab,
) -> SearchResults {
    search(state, &SearchQuery::continue_search(text, tab))
}

/// Executes a Stage 1 (`QuickFind`) or Stage 2 (`DeepSearch`) search against `state`.
#[must_use]
pub fn search(state: &WorkspaceState, query: &SearchQuery) -> SearchResults {
    let trimmed = query.text.trim();
    let tag_filter = CompiledTagFilter::new(state, &query.tag_filter);
    let is_deep = query.mode == SearchMode::DeepSearch;
    let include_logbook = is_deep && query.include_logbook;
    let can_continue_search = query.mode == SearchMode::QuickFind && !trimmed.is_empty();

    if trimmed.is_empty() {
        if tag_filter.is_empty() {
            return SearchResults {
                mode: query.mode,
                tab: query.tab,
                hits: Vec::new(),
                can_continue_search: false,
            };
        }
        // Tag-filter-only query: `ListsAndProjects` returns tag-matched projects,
        // while `All` and `Todos` return tag-matched tasks (per vector `ts-02`),
        // sorted active-before-Logbook prior to applying any limit.
        let mut hits = Vec::new();
        if query.tab == CommandPaletteTab::ListsAndProjects {
            for project in state.projects.values() {
                let is_logged = project.logged_at.is_some();
                if project.trashed_at.is_some() || (is_logged && !include_logbook) {
                    continue;
                }
                if tag_filter.matches_project(state, project) {
                    hits.push(SearchHit {
                        kind: SearchHitKind::Project {
                            project_id: project.id,
                        },
                        title: project.title.clone(),
                        score: if is_logged { 315 } else { 515 },
                        match_source: if is_logged {
                            MatchSource::Logbook
                        } else {
                            MatchSource::Title
                        },
                        is_logged,
                        snippet: None,
                    });
                }
            }
        }
        if matches!(query.tab, CommandPaletteTab::All | CommandPaletteTab::Todos) {
            let archived_headings = build_archived_heading_set(state);
            for task in state.tasks.values() {
                let is_logged = task.is_logged();
                if task.is_trashed()
                    || (is_logged && !include_logbook)
                    || (!is_logged && is_in_archived_heading_from_set(task, &archived_headings))
                {
                    continue;
                }
                if tag_filter.matches_task(state, task) {
                    hits.push(SearchHit {
                        kind: SearchHitKind::Task { task_id: task.id },
                        title: task.title.clone(),
                        score: if is_logged { 300 } else { 500 },
                        match_source: if is_logged {
                            MatchSource::Logbook
                        } else {
                            MatchSource::Title
                        },
                        is_logged,
                        snippet: None,
                    });
                }
            }
        }
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.is_logged.cmp(&b.is_logged))
                .then_with(|| hit_kind_rank(&a.kind).cmp(&hit_kind_rank(&b.kind)))
                .then_with(|| a.title.cmp(&b.title))
        });
        if let Some(limit) = query.limit {
            hits.truncate(limit);
        }
        return SearchResults {
            mode: query.mode,
            tab: query.tab,
            hits,
            can_continue_search: false,
        };
    }

    let prepared = PreparedQuery::new(trimmed);
    let mut hits = Vec::new();

    let include_lists_and_projects = matches!(
        query.tab,
        CommandPaletteTab::All | CommandPaletteTab::ListsAndProjects
    );
    let include_todos = matches!(query.tab, CommandPaletteTab::All | CommandPaletteTab::Todos);
    let include_tags = matches!(query.tab, CommandPaletteTab::All | CommandPaletteTab::Tags);
    let include_commands = matches!(
        query.tab,
        CommandPaletteTab::All | CommandPaletteTab::Commands
    );

    // 1. Built-in views (Stage 1 & 2, ListsAndProjects / All, only when no tag_filter narrows items)
    if include_lists_and_projects && tag_filter.is_empty() {
        for view in BuiltInView::ALL {
            if let Some(score) = prepared.score_title(view.title()) {
                hits.push(SearchHit {
                    kind: SearchHitKind::BuiltInView { view },
                    title: view.title().to_string(),
                    score: score.saturating_add(40),
                    match_source: MatchSource::BuiltInView,
                    is_logged: false,
                    snippet: None,
                });
            }
        }
    }

    // 2. Command Palette actions
    if include_commands && tag_filter.is_empty() {
        for cmd in DEFAULT_PALETTE_COMMANDS {
            let mut best = prepared.score_title(cmd.title);
            for kw in cmd.keywords {
                if let Some(kw_score) = prepared.score_title(kw) {
                    let adjusted = kw_score.saturating_sub(150);
                    best = Some(best.map_or(adjusted, |b| b.max(adjusted)));
                }
            }
            if let Some(score) = best {
                hits.push(SearchHit {
                    kind: SearchHitKind::Command {
                        command_id: cmd.id.to_string(),
                    },
                    title: cmd.title.to_string(),
                    score,
                    match_source: MatchSource::Command,
                    is_logged: false,
                    snippet: None,
                });
            }
        }
    }

    // 3. Areas
    if include_lists_and_projects && tag_filter.is_empty() {
        for area in state.areas.values() {
            if let Some(score) = prepared.score_title(&area.name) {
                hits.push(SearchHit {
                    kind: SearchHitKind::Area { area_id: area.id },
                    title: area.name.clone(),
                    score: score.saturating_add(20),
                    match_source: MatchSource::Title,
                    is_logged: false,
                    snippet: None,
                });
            }
        }
    }

    // 4. Projects (active in Stage 1; + notes & Logbook in Stage 2)
    if include_lists_and_projects {
        for project in state.projects.values() {
            if project.trashed_at.is_some() {
                continue;
            }
            let is_logged = project.logged_at.is_some();
            if is_logged && !include_logbook {
                continue;
            }
            if !tag_filter.matches_project(state, project) {
                continue;
            }

            let title_score = prepared.score_title(&project.title);
            let notes_score = if is_deep && !project.notes.is_empty() {
                prepared.score_body(&project.notes)
            } else {
                None
            };

            let best =
                select_best_entity_match(title_score, notes_score, None, is_logged, &project.notes);
            if let Some((score, match_source, snippet)) = best {
                hits.push(SearchHit {
                    kind: SearchHitKind::Project {
                        project_id: project.id,
                    },
                    title: project.title.clone(),
                    score: score.saturating_add(15),
                    match_source,
                    is_logged,
                    snippet,
                });
            }
        }
    }

    // 5. Active Headings (non-archived headings belonging to non-trashed, non-logged projects)
    if include_lists_and_projects && tag_filter.is_empty() {
        for heading in state.headings.values() {
            if heading.archived_at.is_some() || heading.is_trashed() {
                continue;
            }
            let project_eligible = state.projects.get(&heading.project_id).is_some_and(|p| {
                p.trashed_at.is_none() && (include_logbook || p.logged_at.is_none())
            });
            if !project_eligible {
                continue;
            }
            if let Some(score) = prepared.score_title(&heading.title) {
                hits.push(SearchHit {
                    kind: SearchHitKind::Heading {
                        heading_id: heading.id,
                        project_id: heading.project_id,
                    },
                    title: heading.title.clone(),
                    score,
                    match_source: MatchSource::Title,
                    is_logged: false,
                    snippet: None,
                });
            }
        }
    }

    // 6. Tags
    if include_tags && tag_filter.is_empty() {
        for tag in state.tags.values() {
            if let Some(score) = prepared.score_title(&tag.name) {
                hits.push(SearchHit {
                    kind: SearchHitKind::Tag { tag_id: tag.id },
                    title: tag.name.clone(),
                    score: score.saturating_add(10),
                    match_source: MatchSource::TagName,
                    is_logged: false,
                    snippet: None,
                });
            }
        }
    }

    // 7. Tasks (active titles in Stage 1; + notes, checklist items, and Logbook in Stage 2)
    if include_todos {
        let archived_headings = build_archived_heading_set(state);
        // In Stage 2, scan checklist items in a single O(C) pass and index best match per task.
        let mut checklist_matches: HashMap<TaskId, (u32, ChecklistItemId, String)> = HashMap::new();
        if is_deep && !state.checklist_items.is_empty() {
            for item in state.checklist_items.values() {
                if let Some(score) = prepared.score_body(&item.text) {
                    match checklist_matches.get(&item.task_id) {
                        Some((existing_score, _, _)) if *existing_score >= score => {}
                        _ => {
                            checklist_matches
                                .insert(item.task_id, (score, item.id, item.text.clone()));
                        }
                    }
                }
            }
        }

        for task in state.tasks.values() {
            if task.is_trashed() {
                continue;
            }
            let is_logged = task.is_logged();
            if (is_logged && !include_logbook)
                || (!is_logged && is_in_archived_heading_from_set(task, &archived_headings))
            {
                continue;
            }
            if !tag_filter.is_empty() && !tag_filter.matches_task(state, task) {
                continue;
            }

            let title_score = prepared.score_title(&task.title);
            let notes_score = if is_deep && !task.notes.is_empty() {
                prepared.score_body(&task.notes)
            } else {
                None
            };
            let checklist_hit = if is_deep {
                checklist_matches.remove(&task.id)
            } else {
                None
            };

            let best = select_best_entity_match(
                title_score,
                notes_score,
                checklist_hit,
                is_logged,
                &task.notes,
            );
            if let Some((score, match_source, snippet)) = best {
                hits.push(SearchHit {
                    kind: SearchHitKind::Task { task_id: task.id },
                    title: task.title.clone(),
                    score,
                    match_source,
                    is_logged,
                    snippet,
                });
            }
        }
    }

    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.is_logged.cmp(&b.is_logged))
            .then_with(|| hit_kind_rank(&a.kind).cmp(&hit_kind_rank(&b.kind)))
            .then_with(|| a.title.cmp(&b.title))
    });

    if let Some(limit) = query.limit {
        hits.truncate(limit);
    }

    SearchResults {
        mode: query.mode,
        tab: query.tab,
        hits,
        can_continue_search,
    }
}

fn select_best_entity_match(
    title_score: Option<u32>,
    notes_score: Option<u32>,
    checklist_hit: Option<(u32, ChecklistItemId, String)>,
    is_logged: bool,
    notes: &str,
) -> Option<(u32, MatchSource, Option<String>)> {
    // Active items rank: Title (700..1200) > Notes (400..550) > Checklist (350..490).
    // Logged items carry a Logbook penalty so active matches always appear above history.
    let mut best: Option<(u32, MatchSource, Option<String>)> = None;

    if let Some(s) = title_score {
        let adjusted = if is_logged {
            (s / 3).min(320)
        } else {
            s.saturating_add(200)
        };
        let source = if is_logged {
            MatchSource::Logbook
        } else {
            MatchSource::Title
        };
        best = Some((adjusted, source, None));
    }

    if let Some(s) = notes_score {
        let adjusted = if is_logged {
            (s / 4).min(240)
        } else {
            400 + (s / 8).min(150)
        };
        let replace = best.as_ref().is_none_or(|b| adjusted > b.0);
        if replace {
            let source = if is_logged {
                MatchSource::Logbook
            } else {
                MatchSource::Notes
            };
            best = Some((adjusted, source, Some(excerpt(notes))));
        }
    }

    if let Some((s, item_id, text)) = checklist_hit {
        let adjusted = if is_logged {
            (s / 5).min(200)
        } else {
            340 + (s / 10).min(120)
        };
        let replace = best.as_ref().is_none_or(|b| adjusted > b.0);
        if replace {
            let source = if is_logged {
                MatchSource::Logbook
            } else {
                MatchSource::ChecklistItem { item_id }
            };
            best = Some((adjusted, source, Some(excerpt(&text))));
        }
    }

    best
}

fn excerpt(text: &str) -> String {
    const MAX_LEN: usize = 120;
    let trimmed = text.trim();
    if trimmed.chars().count() <= MAX_LEN {
        trimmed.to_string()
    } else {
        let prefix: String = trimmed.chars().take(MAX_LEN - 1).collect();
        format!("{prefix}…")
    }
}

fn hit_kind_rank(kind: &SearchHitKind) -> (u8, String) {
    match kind {
        SearchHitKind::BuiltInView { view } => (0, view.title().to_string()),
        SearchHitKind::Area { area_id } => (1, area_id.to_string()),
        SearchHitKind::Project { project_id } => (2, project_id.to_string()),
        SearchHitKind::Heading { heading_id, .. } => (3, heading_id.to_string()),
        SearchHitKind::Task { task_id } => (4, task_id.to_string()),
        SearchHitKind::Tag { tag_id } => (5, tag_id.to_string()),
        SearchHitKind::Command { command_id } => (6, command_id.clone()),
    }
}

// ============================================================================
// Fast Zero-Allocation ASCII / Unicode Prefix + Substring + Fuzzy Scorer
// ============================================================================

struct PreparedQuery {
    lower: String,
    ascii_lower: Option<Vec<u8>>,
}

impl PreparedQuery {
    fn new(raw: &str) -> Self {
        let lower = raw.to_lowercase();
        let ascii_lower = if lower.is_ascii() {
            Some(lower.as_bytes().to_vec())
        } else {
            None
        };
        Self { lower, ascii_lower }
    }

    /// Scores a title/name candidate using exact, prefix, word-prefix, substring,
    /// and bounded fuzzy subsequence matching.
    #[inline]
    fn score_title(&self, candidate: &str) -> Option<u32> {
        if candidate.is_empty() {
            return None;
        }
        if let Some(q) = &self.ascii_lower
            && candidate.is_ascii()
        {
            return score_ascii_title(q, candidate.as_bytes());
        }
        score_unicode_title(&self.lower, candidate)
    }

    /// Scores longer body text (notes, checklist items) using case-insensitive
    /// exact, prefix, word-boundary, or substring matching (no noisy sparse fuzzy).
    #[inline]
    fn score_body(&self, candidate: &str) -> Option<u32> {
        if candidate.is_empty() {
            return None;
        }
        if let Some(q) = &self.ascii_lower
            && candidate.is_ascii()
        {
            return score_ascii_substring(q, candidate.as_bytes());
        }
        let cand_lower = candidate.to_lowercase();
        score_unicode_substring(&self.lower, &cand_lower)
    }
}

#[inline]
fn is_word_separator(b: u8) -> bool {
    !b.is_ascii_alphanumeric()
}

#[inline]
fn score_ascii_title(q: &[u8], cand: &[u8]) -> Option<u32> {
    if let Some(s) = score_ascii_substring(q, cand) {
        return Some(s);
    }
    score_ascii_fuzzy(q, cand)
}

#[inline]
fn score_ascii_substring(q: &[u8], cand: &[u8]) -> Option<u32> {
    let qlen = q.len();
    let clen = cand.len();
    if qlen == 0 || qlen > clen {
        return None;
    }

    let first = q[0];
    let limit = clen - qlen;
    let mut best_pos: Option<(usize, bool)> = None;

    for i in 0..=limit {
        if cand[i].to_ascii_lowercase() != first {
            continue;
        }
        let mut matched = true;
        for j in 1..qlen {
            if cand[i + j].to_ascii_lowercase() != q[j] {
                matched = false;
                break;
            }
        }
        if matched {
            let at_word_start = i == 0 || is_word_separator(cand[i - 1]);
            if i == 0 {
                // Exact or prefix match — cannot be beaten.
                if clen == qlen {
                    return Some(1000);
                }
                let length_bonus = 80u32.saturating_sub((clen - qlen).min(80) as u32);
                return Some(820 + length_bonus);
            }
            if at_word_start {
                let pos_penalty = (i.min(60)) as u32;
                return Some(700u32.saturating_sub(pos_penalty));
            }
            if best_pos.is_none() {
                best_pos = Some((i, false));
            }
        }
    }

    best_pos.map(|(pos, _)| 540u32.saturating_sub(pos.min(120) as u32))
}

#[inline]
fn score_ascii_fuzzy(q: &[u8], cand: &[u8]) -> Option<u32> {
    let qlen = q.len();
    let clen = cand.len();
    if qlen < 2 || qlen > clen {
        return None;
    }

    let mut qi = 0usize;
    let mut first_match = 0usize;
    let mut last_match = 0usize;
    let mut prev_match = usize::MAX;
    let mut contiguous_hits = 0u32;
    let mut word_start_hits = 0u32;

    for (ci, &cb) in cand.iter().enumerate() {
        if cb.to_ascii_lowercase() == q[qi] {
            if qi == 0 {
                first_match = ci;
            }
            if prev_match != usize::MAX && ci == prev_match + 1 {
                contiguous_hits += 1;
            }
            let is_camel = ci > 0 && cb.is_ascii_uppercase() && cand[ci - 1].is_ascii_lowercase();
            if ci == 0 || is_word_separator(cand[ci - 1]) || is_camel {
                word_start_hits += 1;
            }
            prev_match = ci;
            last_match = ci;
            qi += 1;
            if qi == qlen {
                break;
            }
        }
    }

    if qi != qlen {
        return None;
    }

    // Require meaningful match structure (word starts or contiguous characters) so
    // random scattered letters across a long title do not create false positives.
    let quality = contiguous_hits + word_start_hits;
    let min_quality = (qlen as u32).div_ceil(2);
    if quality < min_quality {
        return None;
    }

    let span = (last_match - first_match + 1) as u32;
    let gap_penalty = span.saturating_sub(qlen as u32).min(140);
    let score = 260u32
        .saturating_add(word_start_hits * 25)
        .saturating_add(contiguous_hits * 20)
        .saturating_sub(gap_penalty);
    Some(score.max(100))
}

fn score_unicode_title(q_lower: &str, candidate: &str) -> Option<u32> {
    let cand_lower = candidate.to_lowercase();
    if let Some(s) = score_unicode_substring(q_lower, &cand_lower) {
        return Some(s);
    }

    let q_chars: Vec<char> = q_lower.chars().collect();
    if q_chars.len() < 2 {
        return None;
    }
    let mut qi = 0usize;
    let mut prev_sep = true;
    let mut word_start_hits = 0u32;
    let mut contiguous_hits = 0u32;
    let mut prev_idx = usize::MAX;
    let mut first_idx = 0usize;
    let mut last_idx = 0usize;

    for (ci, ch) in cand_lower.chars().enumerate() {
        if ch == q_chars[qi] {
            if qi == 0 {
                first_idx = ci;
            }
            if prev_idx != usize::MAX && ci == prev_idx + 1 {
                contiguous_hits += 1;
            }
            if prev_sep {
                word_start_hits += 1;
            }
            prev_idx = ci;
            last_idx = ci;
            qi += 1;
            if qi == q_chars.len() {
                break;
            }
        }
        prev_sep = !ch.is_alphanumeric();
    }

    if qi != q_chars.len() {
        return None;
    }
    let quality = contiguous_hits + word_start_hits;
    if quality < (q_chars.len() as u32).div_ceil(2) {
        return None;
    }
    let span = (last_idx - first_idx + 1) as u32;
    let gap_penalty = span.saturating_sub(q_chars.len() as u32).min(140);
    Some(
        260u32
            .saturating_add(word_start_hits * 25)
            .saturating_add(contiguous_hits * 20)
            .saturating_sub(gap_penalty)
            .max(100),
    )
}

fn score_unicode_substring(q_lower: &str, cand_lower: &str) -> Option<u32> {
    if cand_lower == q_lower {
        return Some(1000);
    }
    if cand_lower.starts_with(q_lower) {
        let extra = cand_lower.len().saturating_sub(q_lower.len()).min(80) as u32;
        return Some(820 + (80 - extra));
    }
    let pos = cand_lower.find(q_lower)?;
    let at_word_start = cand_lower[..pos]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric());
    if at_word_start {
        Some(700u32.saturating_sub(pos.min(60) as u32))
    } else {
        Some(540u32.saturating_sub(pos.min(120) as u32))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::model::{
        Area, Heading, LifecycleState, PlanningBucket, ProcessingState, Project, Tag, Task,
        TaskParent, Timestamp, UserId,
    };
    use crate::wire::{ConformanceSuite, TagsAndSearchExpected, TagsAndSearchInput};

    const VECTOR_02_JSON: &str = include_str!("../../../contracts/vectors/02-tags-and-search.json");

    fn ts(ms: i64) -> Timestamp {
        Timestamp::from_millis(ms)
    }

    fn sample_state() -> (WorkspaceState, TaskId, ProjectId, AreaId, HeadingId, TagId) {
        let user = UserId::new();
        let area_id = AreaId::new();
        let project_id = ProjectId::new();
        let heading_id = HeadingId::new();
        let tag_id = TagId::new();
        let task_id = TaskId::new();
        let logged_task_id = TaskId::new();
        let trashed_task_id = TaskId::new();

        let mut state = WorkspaceState::new();
        state.areas.insert(
            area_id,
            Area {
                id: area_id,
                name: "Platform Engineering".to_string(),
                tag_ids: vec![],
                created_by: user,
                updated_by: user,
                created_at: ts(100),
                updated_at: ts(100),
            },
        );
        state.projects.insert(
            project_id,
            Project {
                id: project_id,
                title: "OpenDing Core Engine".to_string(),
                notes: "Architecture note mentioning wasm-bindgen bridge".to_string(),
                area_id: Some(area_id),
                planning: PlanningBucket::Active,
                deadline: None,
                evening_intent: false,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                tag_ids: vec![],
                created_by: user,
                updated_by: user,
                created_at: ts(100),
                updated_at: ts(100),
            },
        );
        state.headings.insert(
            heading_id,
            Heading {
                id: heading_id,
                project_id,
                title: "Query Predicates Milestone".to_string(),
                archived_at: None,
                trashed_at: None,
                created_at: ts(100),
                updated_at: ts(100),
            },
        );
        state.tags.insert(
            tag_id,
            Tag {
                id: tag_id,
                name: "RustCore".to_string(),
                parent_id: None,
                shortcut_slot: Some(1),
                created_at: ts(100),
                updated_at: ts(100),
            },
        );
        state.tasks.insert(
            task_id,
            Task {
                id: task_id,
                title: "Implement OpenDing search engine".to_string(),
                notes: "Supports fuzzy prefix matching and deep notes lookup.".to_string(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                deadline: None,
                effort_minutes: Some(45),
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                assignee_id: None,
                created_by: user,
                updated_by: user,
                completed_by: None,
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![tag_id],
                created_at: ts(100),
                updated_at: ts(100),
            },
        );
        state.tasks.insert(
            logged_task_id,
            Task {
                id: logged_task_id,
                title: "Old OpenDing prototype".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                lifecycle: LifecycleState::Completed { at: ts(90) },
                logged_at: Some(ts(95)),
                trashed_at: None,
                assignee_id: None,
                created_by: user,
                updated_by: user,
                completed_by: Some(user),
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![],
                created_at: ts(80),
                updated_at: ts(95),
            },
        );
        state.tasks.insert(
            trashed_task_id,
            Task {
                id: trashed_task_id,
                title: "Trashed OpenDing draft".to_string(),
                notes: "secret-trash-term".to_string(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: Some(ts(99)),
                assignee_id: None,
                created_by: user,
                updated_by: user,
                completed_by: None,
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![],
                created_at: ts(80),
                updated_at: ts(99),
            },
        );

        (state, task_id, project_id, area_id, heading_id, tag_id)
    }

    #[test]
    fn conformance_vector_02_all_search_and_tag_cases() {
        let suite: ConformanceSuite<TagsAndSearchInput, TagsAndSearchExpected> =
            serde_json::from_str(VECTOR_02_JSON).expect("vector 02 JSON should parse");
        assert_eq!(suite.suite_id, "02-tags-and-search");
        assert_eq!(suite.cases.len(), 5);

        for case in &suite.cases {
            let state = WorkspaceState::from_snapshot(case.input.state.clone());
            let query = SearchQuery {
                text: case.input.search_text.clone().unwrap_or_default(),
                mode: case.input.search_mode,
                tab: CommandPaletteTab::All,
                include_logbook: case.input.include_logbook,
                tag_filter: case.input.tag_filter_ids.clone(),
                limit: None,
            };
            let results = search(&state, &query);
            assert_eq!(
                results.matched_task_ids(),
                case.expected.matched_task_ids,
                "case {} matched_task_ids mismatch",
                case.id
            );
            assert_eq!(
                results.matched_project_ids(),
                case.expected.matched_project_ids,
                "case {} matched_project_ids mismatch",
                case.id
            );
            assert_eq!(
                results.matched_tag_ids(),
                case.expected.matched_tag_ids,
                "case {} matched_tag_ids mismatch",
                case.id
            );
        }
    }

    #[test]
    fn quick_find_scoped_command_palette_tabs_and_fuzzy_scoring() {
        let (state, task_id, project_id, area_id, heading_id, tag_id) = sample_state();

        // Tab: All matches task, project, and built-in views/commands, but excludes logged & trashed.
        let all = quick_find(&state, "OpenDing", CommandPaletteTab::All);
        assert!(all.can_continue_search);
        assert_eq!(all.matched_task_ids(), vec![task_id]);
        assert_eq!(all.matched_project_ids(), vec![project_id]);

        // Tab: ListsAndProjects includes views, areas, projects, headings; excludes tasks, tags, commands.
        let lists_area = quick_find(&state, "Platform", CommandPaletteTab::ListsAndProjects);
        assert_eq!(lists_area.matched_area_ids(), vec![area_id]);
        assert!(lists_area.matched_task_ids().is_empty());

        let lists_heading = quick_find(&state, "Predicates", CommandPaletteTab::ListsAndProjects);
        assert_eq!(lists_heading.matched_heading_ids(), vec![heading_id]);

        let lists_view = quick_find(&state, "tod", CommandPaletteTab::ListsAndProjects);
        assert!(lists_view.matched_views().contains(&BuiltInView::Today));
        assert!(lists_view.matched_command_ids().is_empty());

        // Tab: Todos returns only tasks.
        let todos = quick_find(&state, "OpenDing", CommandPaletteTab::Todos);
        assert_eq!(todos.matched_task_ids(), vec![task_id]);
        assert!(todos.matched_project_ids().is_empty());

        // Tab: Tags returns only tags (with fuzzy acronym match `rc` -> `RustCore`).
        let tags = quick_find(&state, "rc", CommandPaletteTab::Tags);
        assert_eq!(tags.matched_tag_ids(), vec![tag_id]);
        assert!(tags.matched_task_ids().is_empty());

        // Tab: Commands returns only Command Palette commands.
        let cmds = quick_find(&state, "new to", CommandPaletteTab::Commands);
        assert_eq!(cmds.matched_command_ids(), vec!["new_todo"]);
        assert!(cmds.matched_views().is_empty());

        // Stage 1 excludes notes; Stage 2 (ContinueSearch) finds notes + Logbook, never Trash.
        assert!(
            quick_find(&state, "wasm-bindgen", CommandPaletteTab::All)
                .hits
                .is_empty()
        );
        let deep_proj = continue_search(&state, "wasm-bindgen", CommandPaletteTab::All);
        assert!(!deep_proj.can_continue_search);
        assert_eq!(deep_proj.matched_project_ids(), vec![project_id]);
        assert_eq!(deep_proj.hits[0].match_source, MatchSource::Notes);

        let deep_all = continue_search(&state, "OpenDing", CommandPaletteTab::Todos);
        assert_eq!(deep_all.matched_task_ids().len(), 2);
        assert_eq!(deep_all.matched_task_ids()[0], task_id); // active ranks above logbook
        assert!(deep_all.hits[1].is_logged);

        // Trashed items are never returned even in Stage 2.
        assert!(
            continue_search(&state, "secret-trash-term", CommandPaletteTab::All)
                .hits
                .is_empty()
        );
    }

    #[test]
    fn quick_find_ranks_exact_over_prefix_over_substring_over_fuzzy() {
        let user = UserId::new();
        let mut state = WorkspaceState::new();
        let titles = [
            ("t_fuzzy", "Fast Local Cache Runner"),
            ("t_sub", "Upgrade syncflow engine"),
            ("t_prefix", "syncflow v2 rollout"),
            ("t_exact", "syncflow"),
        ];
        let mut ids = HashMap::new();
        for (k, title) in titles {
            let id = TaskId::new();
            ids.insert(k, id);
            state.tasks.insert(
                id,
                Task {
                    id,
                    title: title.to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Processed,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    lifecycle: LifecycleState::Open,
                    logged_at: None,
                    trashed_at: None,
                    assignee_id: None,
                    created_by: user,
                    updated_by: user,
                    completed_by: None,
                    repeat_occurrence: None,
                    source_url: None,
                    tag_ids: vec![],
                    created_at: ts(100),
                    updated_at: ts(100),
                },
            );
        }

        let res = quick_find(&state, "syncflow", CommandPaletteTab::Todos);
        assert_eq!(
            res.matched_task_ids(),
            vec![ids["t_exact"], ids["t_prefix"], ids["t_sub"]]
        );

        let fuzzy = quick_find(&state, "flcr", CommandPaletteTab::Todos);
        assert_eq!(fuzzy.matched_task_ids(), vec![ids["t_fuzzy"]]);
    }

    #[test]
    fn deep_search_respects_include_logbook_flag_and_unicode_queries() {
        let (mut state, task_id, _, _, _, _) = sample_state();
        let user = UserId::new();
        let unicode_id = TaskId::new();
        state.tasks.insert(
            unicode_id,
            Task {
                id: unicode_id,
                title: "Café résumé review".to_string(),
                notes: "Check naïve UTF-8 casing".to_string(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                assignee_id: None,
                created_by: user,
                updated_by: user,
                completed_by: None,
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![],
                created_at: ts(100),
                updated_at: ts(100),
            },
        );

        let no_logbook = search(
            &state,
            &SearchQuery::continue_search("OpenDing", CommandPaletteTab::Todos)
                .with_include_logbook(false),
        );
        assert_eq!(no_logbook.matched_task_ids(), vec![task_id]);

        let unicode_title = quick_find(&state, "CAFÉ", CommandPaletteTab::Todos);
        assert_eq!(unicode_title.matched_task_ids(), vec![unicode_id]);

        let unicode_notes = continue_search(&state, "NAÏVE", CommandPaletteTab::Todos);
        assert_eq!(unicode_notes.matched_task_ids(), vec![unicode_id]);
    }

    #[test]
    fn empty_text_tag_filter_includes_projects_and_sorts_before_limit() {
        let user = UserId::new();
        let tag_id = TagId::new();
        let mut state = WorkspaceState::new();

        state.tags.insert(
            tag_id,
            Tag {
                id: tag_id,
                name: "Focus".to_string(),
                parent_id: None,
                shortcut_slot: Some(1),
                created_at: ts(1),
                updated_at: ts(1),
            },
        );

        let proj_id = ProjectId::new();
        state.projects.insert(
            proj_id,
            Project {
                id: proj_id,
                title: "Tagged Project".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                evening_intent: false,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                tag_ids: vec![tag_id],
                created_by: user,
                updated_by: user,
                created_at: ts(1),
                updated_at: ts(1),
            },
        );

        // Give the logged task a lower UUID so BTreeMap iteration visits it BEFORE the active task.
        let logged_task_id = TaskId::from_uuid(
            uuid::Uuid::parse_str("00000000-0000-7000-8000-000000000001").unwrap(),
        );
        let active_task_id = TaskId::from_uuid(
            uuid::Uuid::parse_str("ffffffff-ffff-7000-8000-ffffffffffff").unwrap(),
        );

        state.tasks.insert(
            logged_task_id,
            Task {
                id: logged_task_id,
                title: "Archived tagged task".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                lifecycle: LifecycleState::Completed { at: ts(10) },
                logged_at: Some(ts(20)),
                trashed_at: None,
                assignee_id: None,
                created_by: user,
                updated_by: user,
                completed_by: Some(user),
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![tag_id],
                created_at: ts(1),
                updated_at: ts(20),
            },
        );
        state.tasks.insert(
            active_task_id,
            Task {
                id: active_task_id,
                title: "Active tagged task".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                assignee_id: None,
                created_by: user,
                updated_by: user,
                completed_by: None,
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![tag_id],
                created_at: ts(2),
                updated_at: ts(2),
            },
        );

        // ListsAndProjects returns the matching project.
        let lists = search(
            &state,
            &SearchQuery::quick_find("", CommandPaletteTab::ListsAndProjects)
                .with_tags(vec![tag_id]),
        );
        assert_eq!(lists.matched_project_ids(), vec![proj_id]);
        assert!(lists.matched_task_ids().is_empty());

        // All returns tag-matched tasks only when text is empty (consistent with vector ts-02).
        let all = search(
            &state,
            &SearchQuery::quick_find("", CommandPaletteTab::All).with_tags(vec![tag_id]),
        );
        assert!(all.matched_project_ids().is_empty());
        assert_eq!(all.matched_task_ids(), vec![active_task_id]);

        // DeepSearch + include_logbook + limit=1 on Todos must sort active (500) ahead of logged (300) before truncating.
        let limited = search(
            &state,
            &SearchQuery::continue_search("", CommandPaletteTab::Todos)
                .with_tags(vec![tag_id])
                .with_limit(1),
        );
        assert_eq!(limited.matched_task_ids(), vec![active_task_id]);
        assert!(!limited.hits[0].is_logged);
    }

    #[test]
    fn quick_find_perf_5000_tasks_200_projects() {
        let user = UserId::new();
        let mut state = WorkspaceState::new();
        for i in 0..200u32 {
            let pid = ProjectId::new();
            state.projects.insert(
                pid,
                Project {
                    id: pid,
                    title: format!("Project Initiative {i:03}"),
                    notes: String::new(),
                    area_id: None,
                    planning: PlanningBucket::Active,
                    deadline: None,
                    evening_intent: false,
                    lifecycle: LifecycleState::Open,
                    logged_at: None,
                    trashed_at: None,
                    tag_ids: vec![],
                    created_by: user,
                    updated_by: user,
                    created_at: ts(i64::from(i)),
                    updated_at: ts(i64::from(i)),
                },
            );
        }
        for i in 0..5_000u32 {
            let tid = TaskId::new();
            let title = if i % 500 == 0 {
                format!("Benchmark telemetry milestone {i}")
            } else {
                format!("Routine engineering deliverable item {i}")
            };
            state.tasks.insert(
                tid,
                Task {
                    id: tid,
                    title,
                    notes: String::new(),
                    processing: ProcessingState::Processed,
                    parent: None,
                    deadline: None,
                    effort_minutes: Some(15),
                    lifecycle: LifecycleState::Open,
                    logged_at: None,
                    trashed_at: None,
                    assignee_id: None,
                    created_by: user,
                    updated_by: user,
                    completed_by: None,
                    repeat_occurrence: None,
                    source_url: None,
                    tag_ids: vec![],
                    created_at: ts(i64::from(i)),
                    updated_at: ts(i64::from(i)),
                },
            );
        }

        let start = Instant::now();
        let results = quick_find(&state, "telemetry", CommandPaletteTab::All);
        let elapsed = start.elapsed();

        println!("perf(5000 tasks, 200 projects): QuickFind={:?}", elapsed);

        assert_eq!(results.matched_task_ids().len(), 10);
        #[cfg(not(debug_assertions))]
        assert!(
            elapsed.as_micros() < 5_000,
            "QuickFind on 5k tasks + 200 projects took {:?}, expected <5ms",
            elapsed
        );
        #[cfg(debug_assertions)]
        assert!(
            elapsed.as_millis() < 100,
            "QuickFind debug timing unexpectedly slow: {:?}",
            elapsed
        );
    }

    #[test]
    fn qa_stage2_checklist_snippet_archived_heading_and_trashed_project() {
        let (mut state, task_id, project_id, _, _, _) = sample_state();
        let user = UserId::new();

        // Checklist item with >120 chars to exercise Stage 2 MatchSource::ChecklistItem & snippet truncation.
        let checklist_id = ChecklistItemId::new();
        let long_text = format!("Verify canary-token-77 {}", "x".repeat(130));
        state.checklist_items.insert(
            checklist_id,
            crate::model::ChecklistItem {
                id: checklist_id,
                task_id,
                text: long_text,
                completed: false,
                created_at: ts(101),
                updated_at: ts(101),
            },
        );

        // Archived heading must never appear in Stage 1 or Stage 2.
        let archived_heading_id = HeadingId::new();
        state.headings.insert(
            archived_heading_id,
            Heading {
                id: archived_heading_id,
                project_id,
                title: "ArchivedSecretHeading".to_string(),
                archived_at: Some(ts(102)),
                trashed_at: None,
                created_at: ts(100),
                updated_at: ts(102),
            },
        );

        // Trashed project must never appear in Stage 1 or Stage 2.
        let trashed_project_id = ProjectId::new();
        state.projects.insert(
            trashed_project_id,
            Project {
                id: trashed_project_id,
                title: "TrashedSecretProject".to_string(),
                notes: "trashed-project-note".to_string(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                evening_intent: false,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: Some(ts(103)),
                tag_ids: vec![],
                created_by: user,
                updated_by: user,
                created_at: ts(100),
                updated_at: ts(103),
            },
        );

        // Logged project with notes searchable in Stage 2 under ListsAndProjects.
        let logged_project_id = ProjectId::new();
        state.projects.insert(
            logged_project_id,
            Project {
                id: logged_project_id,
                title: "Shipped Archive".to_string(),
                notes: "Postmortem notes for archived-proj-needle".to_string(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                evening_intent: false,
                lifecycle: LifecycleState::Completed { at: ts(104) },
                logged_at: Some(ts(105)),
                trashed_at: None,
                tag_ids: vec![],
                created_by: user,
                updated_by: user,
                created_at: ts(100),
                updated_at: ts(105),
            },
        );

        // Whitespace-only query without tag filter yields empty hits and cannot continue search.
        let blank = quick_find(&state, "   ", CommandPaletteTab::All);
        assert!(blank.hits.is_empty());
        assert!(!blank.can_continue_search);

        // Stage 1 skips checklist text; Stage 2 returns ChecklistItem match with truncated snippet.
        assert!(
            quick_find(&state, "canary-token-77", CommandPaletteTab::Todos)
                .hits
                .is_empty()
        );
        let deep_check = continue_search(&state, "canary-token-77", CommandPaletteTab::Todos);
        assert_eq!(deep_check.matched_task_ids(), vec![task_id]);
        assert_eq!(
            deep_check.hits[0].match_source,
            MatchSource::ChecklistItem {
                item_id: checklist_id
            }
        );
        let snippet = deep_check.hits[0]
            .snippet
            .as_deref()
            .expect("checklist snippet present");
        assert!(snippet.ends_with('…'));
        assert_eq!(snippet.chars().count(), 120);

        // Archived heading and trashed project excluded in both stages.
        assert!(
            continue_search(&state, "ArchivedSecretHeading", CommandPaletteTab::All)
                .hits
                .is_empty()
        );
        assert!(
            continue_search(&state, "TrashedSecretProject", CommandPaletteTab::All)
                .hits
                .is_empty()
        );
        assert!(
            continue_search(&state, "trashed-project-note", CommandPaletteTab::All)
                .hits
                .is_empty()
        );

        // Stage 2 ListsAndProjects finds logged project notes and marks Logbook source.
        assert!(
            quick_find(
                &state,
                "archived-proj-needle",
                CommandPaletteTab::ListsAndProjects
            )
            .hits
            .is_empty()
        );
        let deep_logged_proj = continue_search(
            &state,
            "archived-proj-needle",
            CommandPaletteTab::ListsAndProjects,
        );
        assert_eq!(
            deep_logged_proj.matched_project_ids(),
            vec![logged_project_id]
        );
        assert!(deep_logged_proj.hits[0].is_logged);
        assert_eq!(deep_logged_proj.hits[0].match_source, MatchSource::Logbook);
        assert!(deep_logged_proj.matched_task_ids().is_empty());
    }

    #[test]
    fn archived_heading_tasks_excluded_from_search_and_restored_on_unarchive() {
        let (mut state, _, project_id, _, _, tag_id) = sample_state();
        let user = UserId::new();
        let archived_heading_id = HeadingId::new();
        state.headings.insert(
            archived_heading_id,
            Heading {
                id: archived_heading_id,
                project_id,
                title: "ArchivedPhaseHeading".to_string(),
                archived_at: Some(ts(200)),
                trashed_at: None,
                created_at: ts(100),
                updated_at: ts(200),
            },
        );

        let hidden_task_id = TaskId::new();
        state.tasks.insert(
            hidden_task_id,
            Task {
                id: hidden_task_id,
                title: "TuckedArchivedTask".to_string(),
                notes: "secret-archived-note-needle".to_string(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(archived_heading_id),
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                completed_by: None,
                repeat_occurrence: None,
                tag_ids: vec![tag_id],
                created_by: user,
                updated_by: user,
                created_at: ts(150),
                updated_at: ts(150),
            },
        );

        let checklist_id = ChecklistItemId::new();
        state.checklist_items.insert(
            checklist_id,
            crate::model::ChecklistItem {
                id: checklist_id,
                task_id: hidden_task_id,
                text: "tucked-checklist-needle".to_string(),
                completed: false,
                created_at: ts(151),
                updated_at: ts(151),
            },
        );

        // A logged task whose heading was later archived remains searchable in Logbook (Stage 2).
        let logged_in_archived_id = TaskId::new();
        state.tasks.insert(
            logged_in_archived_id,
            Task {
                id: logged_in_archived_id,
                title: "LoggedArchivedHeadingTask".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(archived_heading_id),
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                lifecycle: LifecycleState::Completed { at: ts(160) },
                logged_at: Some(ts(161)),
                trashed_at: None,
                completed_by: Some(user),
                repeat_occurrence: None,
                tag_ids: vec![tag_id],
                created_by: user,
                updated_by: user,
                created_at: ts(140),
                updated_at: ts(161),
            },
        );

        // Excluded from Stage 1 QuickFind, Stage 2 DeepSearch (title, notes, checklist), and tag-filter-only search.
        assert!(
            quick_find(&state, "TuckedArchivedTask", CommandPaletteTab::All)
                .hits
                .is_empty()
        );
        assert!(
            continue_search(&state, "TuckedArchivedTask", CommandPaletteTab::All)
                .hits
                .is_empty()
        );
        assert!(
            continue_search(
                &state,
                "secret-archived-note-needle",
                CommandPaletteTab::Todos
            )
            .hits
            .is_empty()
        );
        assert!(
            continue_search(&state, "tucked-checklist-needle", CommandPaletteTab::Todos)
                .hits
                .is_empty()
        );

        let tag_quick = search(
            &state,
            &SearchQuery::quick_find("", CommandPaletteTab::Todos).with_tags(vec![tag_id]),
        );
        assert!(!tag_quick.matched_task_ids().contains(&hidden_task_id));
        assert!(
            !tag_quick
                .matched_task_ids()
                .contains(&logged_in_archived_id)
        );

        let tag_deep = search(
            &state,
            &SearchQuery::continue_search("", CommandPaletteTab::Todos).with_tags(vec![tag_id]),
        );
        assert!(!tag_deep.matched_task_ids().contains(&hidden_task_id));
        assert!(tag_deep.matched_task_ids().contains(&logged_in_archived_id));

        // Logged task in archived heading excluded from Stage 1, found in Stage 2 Logbook.
        assert!(
            quick_find(
                &state,
                "LoggedArchivedHeadingTask",
                CommandPaletteTab::Todos
            )
            .hits
            .is_empty()
        );
        let deep_logged = continue_search(
            &state,
            "LoggedArchivedHeadingTask",
            CommandPaletteTab::Todos,
        );
        assert_eq!(deep_logged.matched_task_ids(), vec![logged_in_archived_id]);
        assert_eq!(deep_logged.hits[0].match_source, MatchSource::Logbook);

        // UnarchiveHeading restores the task across QuickFind, DeepSearch, and tag-filter-only search.
        crate::reducer::apply_action(
            &mut state,
            crate::action::DomainAction::UnarchiveHeading {
                heading_id: archived_heading_id,
            },
            crate::action::ActionMetadata {
                op_id: crate::model::OpId::new(),
                actor_id: crate::model::ActorId::from_uuid(user.as_uuid()),
                actor_type: crate::model::ActorType::Human,
                timestamp_ms: ts(300),
            },
        )
        .expect("unarchive heading");

        assert_eq!(
            quick_find(&state, "TuckedArchivedTask", CommandPaletteTab::Todos).matched_task_ids(),
            vec![hidden_task_id]
        );
        assert_eq!(
            continue_search(
                &state,
                "secret-archived-note-needle",
                CommandPaletteTab::Todos
            )
            .matched_task_ids(),
            vec![hidden_task_id]
        );
        assert_eq!(
            continue_search(&state, "tucked-checklist-needle", CommandPaletteTab::Todos)
                .matched_task_ids(),
            vec![hidden_task_id]
        );
        let tag_quick_after = search(
            &state,
            &SearchQuery::quick_find("", CommandPaletteTab::Todos).with_tags(vec![tag_id]),
        );
        assert!(tag_quick_after.matched_task_ids().contains(&hidden_task_id));
    }
}
