//! Pure view query engine and Things-settled visibility predicates for `opending-core`.
//!
//! All views derive strictly from [`WorkspaceState`] (`UserTaskPlan` + shared
//! `Task`/`Project`/`Area`/`Heading`/`RepeatTemplate` entities) without mutating state.

pub mod views;
pub mod visibility;

use crate::calendar::CalendarDate;
use crate::model::{Snapshot, UserId};
use crate::reducer::WorkspaceState;

pub use views::{
    AllProjectsView, AnytimeView, ArchivedHeadingSection, AreaView, CalendarAgendaEvent,
    DEFAULT_UPCOMING_FORECAST_DAYS, DeadlineCallout, DeadlineTarget, DeadlinesView, GlobalTagView,
    GroupHeader, HeadingSection, InboxView, LogbookFilter, LogbookView, LoggedProjectsView,
    ProjectProgress, ProjectSummary, ProjectView, RepeatTemplateSummary, RepeatingView,
    SomedayView, TaskGroup, TaskViewItem, TodayView, TomorrowView, TrashView,
    TrashedHeadingSummary, UPCOMING_DAILY_WINDOW_DAYS, UpcomingDayBucket, UpcomingMonthBucket,
    UpcomingView, ViewKind, ViewQuery, ViewResult, WorkspaceSummary, inspect_workspace,
};
pub use visibility::{
    OverdueInfo, START_AFTER_DEADLINE_WARNING_CODE, collect_date_warnings, compute_overdue_info,
    date_warning_for_task, effective_planning, is_in_archived_heading, is_parent_project_active,
    is_parent_project_open_container, is_project_active, is_project_visible_in_active_sidebar,
    is_unlogged_terminal_on, is_visible_in_anytime, is_visible_in_inbox, is_visible_in_someday,
    is_visible_in_this_evening, is_visible_in_today, is_visible_in_upcoming,
    midnight_rollover_check, plan_midnight_rollover, resolve_project_tags_indexed,
    resolve_task_tags_indexed, timestamp_to_calendar_date, upcoming_deadline_callout_date,
    upcoming_scheduled_date,
};

/// Evaluates `query` for `user_id` against `state` on `local_today`.
#[must_use]
pub fn evaluate_view(
    state: &WorkspaceState,
    user_id: UserId,
    query: ViewQuery,
    local_today: CalendarDate,
) -> ViewResult {
    views::build_view(state, user_id, &query, local_today)
}

/// Constructs an indexed [`WorkspaceState`] from a serialized [`Snapshot`].
#[must_use]
pub fn workspace_state_from_snapshot(snapshot: Snapshot) -> WorkspaceState {
    WorkspaceState::from_snapshot(snapshot)
}

/// Convenience helper hydrating `snapshot` and evaluating `query` in one call.
#[must_use]
pub fn evaluate_view_from_snapshot(
    snapshot: Snapshot,
    user_id: UserId,
    query: ViewQuery,
    local_today: CalendarDate,
) -> ViewResult {
    let state = WorkspaceState::from_snapshot(snapshot);
    evaluate_view(&state, user_id, query, local_today)
}

#[cfg(test)]
mod tests;
