//! Pure visibility predicates, overdue calculations, non-blocking date warnings,
//! local midnight rollover, and O(1)/O(log P) tag-filter helpers for smart lists.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::calendar::CalendarDate;
use crate::model::{
    HeadingId, LifecycleState, PlanningBucket, ProcessingState, Project, ProjectId, Tag, TagId,
    Task, TaskId, TaskParent, Timestamp, UserId, UserTaskPlan,
};
use crate::reducer::WorkspaceState;
use crate::tags::{ResolvedTags, expand_tag_groups};
use crate::wire::DateWarning;

/// Warning code emitted when a task's scheduled start date is later than its deadline.
pub const START_AFTER_DEADLINE_WARNING_CODE: &str = "start_after_deadline";

const MS_PER_DAY: i64 = 86_400_000;
const MS_PER_MINUTE: i64 = 60_000;

/// Overdue metadata derived for tasks whose scheduled start date and/or deadline
/// falls strictly before `local_today`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverdueInfo {
    /// Maximum overdue day count across scheduled start date and deadline, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days_overdue: Option<u32>,
    /// Number of days past the scheduled start date (`local_today - start_date`), if overdue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_days_overdue: Option<u32>,
    /// Number of days past the deadline (`local_today - deadline`), if overdue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_days_overdue: Option<u32>,
}

/// Converts a UTC epoch-millisecond [`Timestamp`] into a local [`CalendarDate`]
/// using `utc_offset_minutes` (`0` for UTC).
#[must_use]
pub fn timestamp_to_calendar_date(ts: Timestamp, utc_offset_minutes: i32) -> Option<CalendarDate> {
    let shifted_ms = ts
        .as_millis()
        .checked_add(i64::from(utc_offset_minutes).checked_mul(MS_PER_MINUTE)?)?;
    let days_since_epoch = shifted_ms.div_euclid(MS_PER_DAY);
    let delta_days = i32::try_from(days_since_epoch).ok()?;
    let epoch = CalendarDate::new(1970, 1, 1).ok()?;
    epoch.add_days(delta_days).ok()
}

/// Returns the effective [`PlanningBucket`] for `(user_id, task_id)`, defaulting
/// to [`PlanningBucket::Active`] when no [`UserTaskPlan`] record exists.
#[must_use]
pub fn effective_planning(plan: Option<&UserTaskPlan>) -> PlanningBucket {
    plan.map_or(PlanningBucket::Active, |p| p.planning)
}

/// Returns `true` if `project` is currently active on `local_today`.
///
/// A project is inactive if it is trashed, completed/canceled, logged,
/// `Someday`, or scheduled to start strictly after `local_today`.
#[must_use]
pub fn is_project_active(project: &Project, local_today: CalendarDate) -> bool {
    if project.trashed_at.is_some() || project.logged_at.is_some() || !project.lifecycle.is_open() {
        return false;
    }

    match project.planning {
        PlanningBucket::Active => true,
        PlanningBucket::Scheduled(start_date) => start_date <= local_today,
        PlanningBucket::Someday => false,
    }
}

/// Returns `true` if `project` should appear in the active sidebar.
///
/// Someday and future-start projects hide from the active sidebar until they
/// become active or their start date arrives.
#[must_use]
pub fn is_project_visible_in_active_sidebar(project: &Project, local_today: CalendarDate) -> bool {
    is_project_active(project, local_today)
}

/// Returns `true` if `task` belongs to a project heading that has been archived or trashed.
#[must_use]
pub fn is_in_archived_heading(state: &WorkspaceState, task: &Task) -> bool {
    match task.parent {
        Some(TaskParent::Project {
            heading_id: Some(heading_id),
            ..
        }) => state
            .headings
            .get(&heading_id)
            .is_some_and(|heading| heading.archived_at.is_some() || heading.is_trashed()),
        _ => false,
    }
}

/// Returns `true` if `task`'s parent project (if any) is active on `local_today`.
///
/// Tasks with `parent: None` or `TaskParent::Area(_)` have no parent project and
/// return `true`. Returns `false` if the parent project is missing, trashed,
/// completed/canceled, logged, `Someday`, or `Scheduled(d)` where `d > local_today`.
#[must_use]
pub fn is_parent_project_active(
    state: &WorkspaceState,
    task: &Task,
    local_today: CalendarDate,
) -> bool {
    match task.parent {
        None | Some(TaskParent::Area(_)) => true,
        Some(TaskParent::Project { project_id, .. }) => state
            .projects
            .get(&project_id)
            .is_some_and(|project| is_project_active(project, local_today)),
    }
}

/// Returns `true` if `task`'s parent project (if any) is neither trashed, closed,
/// nor logged (ignoring whether the project is `Someday` or future-scheduled).
#[must_use]
pub fn is_parent_project_open_container(state: &WorkspaceState, task: &Task) -> bool {
    match task.parent {
        None | Some(TaskParent::Area(_)) => true,
        Some(TaskParent::Project { project_id, .. }) => {
            state.projects.get(&project_id).is_some_and(|project| {
                project.trashed_at.is_none()
                    && project.logged_at.is_none()
                    && project.lifecycle.is_open()
            })
        }
    }
}

/// Returns `true` if `task` is an unlogged completed/canceled item whose terminal
/// timestamp falls on `local_today` (manual-logging retention in Today).
#[must_use]
pub fn is_unlogged_terminal_on(
    task: &Task,
    local_today: CalendarDate,
    utc_offset_minutes: i32,
) -> bool {
    if task.is_trashed() || task.is_logged() {
        return false;
    }
    match task.lifecycle {
        LifecycleState::Open => false,
        LifecycleState::Completed { at } | LifecycleState::Canceled { at } => {
            timestamp_to_calendar_date(at, utc_offset_minutes) == Some(local_today)
        }
    }
}

/// Computes overdue start-date and deadline day counts relative to `local_today`.
#[must_use]
pub fn compute_overdue_info(
    task: &Task,
    plan: Option<&UserTaskPlan>,
    local_today: CalendarDate,
) -> OverdueInfo {
    let start_days_overdue = match effective_planning(plan) {
        PlanningBucket::Scheduled(start_date) if start_date < local_today => {
            u32::try_from(local_today.days_since(start_date)).ok()
        }
        _ => None,
    };

    let deadline_days_overdue = match task.deadline {
        Some(deadline) if deadline < local_today => {
            u32::try_from(local_today.days_since(deadline)).ok()
        }
        _ => None,
    };

    let days_overdue = match (start_days_overdue, deadline_days_overdue) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    OverdueInfo {
        days_overdue,
        start_days_overdue,
        deadline_days_overdue,
    }
}

/// Returns a non-blocking `start_after_deadline` [`DateWarning`] when an active
/// task has a scheduled start date strictly later than its deadline.
#[must_use]
pub fn date_warning_for_task(task: &Task, plan: Option<&UserTaskPlan>) -> Option<DateWarning> {
    if task.is_trashed() || task.is_logged() || !task.lifecycle.is_open() {
        return None;
    }
    if let (PlanningBucket::Scheduled(start_date), Some(deadline)) =
        (effective_planning(plan), task.deadline)
        && start_date > deadline
    {
        return Some(DateWarning {
            task_id: task.id,
            code: START_AFTER_DEADLINE_WARNING_CODE.to_string(),
            start_date,
            deadline,
        });
    }
    None
}

/// Collects all non-blocking `start_after_deadline` warnings for `user_id` across
/// the workspace in deterministic [`TaskId`] order.
#[must_use]
pub fn collect_date_warnings(state: &WorkspaceState, user_id: UserId) -> Vec<DateWarning> {
    let mut warnings = Vec::new();
    let mut plan_iter = user_plans_iter(state, user_id).peekable();

    for (task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, *task_id);
        if is_in_archived_heading(state, task) {
            continue;
        }
        if let Some(warning) = date_warning_for_task(task, plan) {
            warnings.push(warning);
        }
    }

    warnings
}

/// Returns `true` if `task` is visible in **Inbox**.
#[must_use]
pub fn is_visible_in_inbox(task: &Task, plan: Option<&UserTaskPlan>) -> bool {
    if task.is_trashed() || task.is_logged() {
        return false;
    }
    task.processing == ProcessingState::Inbox && effective_planning(plan) == PlanningBucket::Active
}

/// Returns `true` if `task` is visible in **Today** for `user_id` on `local_today`.
///
/// A non-trashed, non-logged task appears in Today when ANY of the following holds:
/// 1. `user_plan.planning` is `Scheduled(d)` with `d <= local_today` (for open or
///    unlogged manual-logging items),
/// 2. `task.deadline <= local_today` AND `user_plan.planning != Someday` AND
///    `is_parent_project_active(state, task, local_today)` (for open items), or
/// 3. The task is an unlogged manual-logging item completed or canceled on `local_today`.
#[must_use]
pub fn is_visible_in_today(
    state: &WorkspaceState,
    task: &Task,
    plan: Option<&UserTaskPlan>,
    local_today: CalendarDate,
    utc_offset_minutes: i32,
) -> bool {
    if task.is_trashed() || task.is_logged() || is_in_archived_heading(state, task) {
        return false;
    }

    let parent_active = is_parent_project_active(state, task, local_today);
    is_visible_in_today_with_parent_active(
        task,
        plan,
        parent_active,
        local_today,
        utc_offset_minutes,
    )
}

#[inline]
pub(crate) fn is_visible_in_today_with_parent_active(
    task: &Task,
    plan: Option<&UserTaskPlan>,
    parent_project_active: bool,
    local_today: CalendarDate,
    utc_offset_minutes: i32,
) -> bool {
    if task.is_trashed() || task.is_logged() {
        return false;
    }

    let planning = effective_planning(plan);

    if task.lifecycle.is_open()
        && matches!(planning, PlanningBucket::Scheduled(d) if d <= local_today)
    {
        return true;
    }

    if task.lifecycle.is_open()
        && task.deadline.is_some_and(|d| d <= local_today)
        && planning != PlanningBucket::Someday
        && parent_project_active
    {
        return true;
    }

    is_unlogged_terminal_on(task, local_today, utc_offset_minutes)
}

/// Returns `true` if `task` belongs in the **This Evening** subsection of Today.
///
/// Strictly requires `plan.evening_intent == true` AND `plan.planning == Scheduled(local_today)`.
/// Overdue items (`scheduled < local_today`) always render in daytime Today even before
/// [`midnight_rollover_check`] persists the cleared `evening_intent`.
#[must_use]
pub fn is_visible_in_this_evening(
    state: &WorkspaceState,
    task: &Task,
    plan: Option<&UserTaskPlan>,
    local_today: CalendarDate,
    utc_offset_minutes: i32,
) -> bool {
    if !is_visible_in_today(state, task, plan, local_today, utc_offset_minutes) {
        return false;
    }
    is_evening_eligible(plan, local_today)
}

#[inline]
pub(crate) fn is_evening_eligible(plan: Option<&UserTaskPlan>, local_today: CalendarDate) -> bool {
    plan.is_some_and(|p| p.evening_intent && p.planning == PlanningBucket::Scheduled(local_today))
}

/// Returns `true` if `task` is visible in **Anytime**.
///
/// Includes active (open), non-trashed, non-logged, processed (non-Inbox) tasks
/// whose effective planning is `Active` or `Scheduled(d <= local_today)`,
/// excluding tasks inside Someday or future-start (or inactive) projects.
/// A deadline alone NEVER removes a task from Anytime.
#[must_use]
pub fn is_visible_in_anytime(
    state: &WorkspaceState,
    task: &Task,
    plan: Option<&UserTaskPlan>,
    local_today: CalendarDate,
) -> bool {
    if is_in_archived_heading(state, task) {
        return false;
    }
    let parent_active = is_parent_project_active(state, task, local_today);
    is_visible_in_anytime_with_parent_active(task, plan, parent_active, local_today)
}

#[inline]
pub(crate) fn is_visible_in_anytime_with_parent_active(
    task: &Task,
    plan: Option<&UserTaskPlan>,
    parent_project_active: bool,
    local_today: CalendarDate,
) -> bool {
    if task.is_trashed() || task.is_logged() || !task.lifecycle.is_open() {
        return false;
    }
    if task.processing != ProcessingState::Processed {
        return false;
    }
    if !parent_project_active {
        return false;
    }

    match effective_planning(plan) {
        PlanningBucket::Active => true,
        PlanningBucket::Scheduled(d) => d <= local_today,
        PlanningBucket::Someday => false,
    }
}

/// Returns `Some(start_date)` if `task` is scheduled for a future calendar date
/// in **Upcoming** (`start_date > local_today`).
///
/// Deadline-only tasks (`PlanningBucket::Active` with a future deadline) return
/// `None` here; they remain in Anytime and surface separately as deadline callouts.
#[must_use]
pub fn upcoming_scheduled_date(
    task: &Task,
    plan: Option<&UserTaskPlan>,
    local_today: CalendarDate,
) -> Option<CalendarDate> {
    if task.is_trashed() || task.is_logged() || !task.lifecycle.is_open() {
        return None;
    }
    match effective_planning(plan) {
        PlanningBucket::Scheduled(d) if d > local_today => Some(d),
        _ => None,
    }
}

/// Returns `true` if `task` is scheduled in **Upcoming** (`Scheduled(d > local_today)`).
#[must_use]
pub fn is_visible_in_upcoming(
    task: &Task,
    plan: Option<&UserTaskPlan>,
    local_today: CalendarDate,
) -> bool {
    upcoming_scheduled_date(task, plan, local_today).is_some()
}

/// Returns `true` if `task` should emit a future deadline callout in **Upcoming**
/// on `deadline > local_today`.
#[must_use]
pub fn upcoming_deadline_callout_date(
    state: &WorkspaceState,
    task: &Task,
    plan: Option<&UserTaskPlan>,
    local_today: CalendarDate,
) -> Option<CalendarDate> {
    if is_in_archived_heading(state, task) {
        return None;
    }
    let parent_active = is_parent_project_active(state, task, local_today);
    upcoming_deadline_callout_date_with_parent_active(task, plan, parent_active, local_today)
}

#[inline]
pub(crate) fn upcoming_deadline_callout_date_with_parent_active(
    task: &Task,
    plan: Option<&UserTaskPlan>,
    parent_project_active: bool,
    local_today: CalendarDate,
) -> Option<CalendarDate> {
    if task.is_trashed() || task.is_logged() || !task.lifecycle.is_open() {
        return None;
    }
    if effective_planning(plan) == PlanningBucket::Someday || !parent_project_active {
        return None;
    }
    task.deadline.filter(|&d| d > local_today)
}

/// Returns `true` if `task` is visible in **Someday**.
///
/// Tasks whose own `UserTaskPlan` is `PlanningBucket::Someday` appear in Someday.
/// Active tasks inside a Someday project are suppressed from Anytime without
/// becoming loose Someday tasks (the Someday project itself appears in Someday).
#[must_use]
pub fn is_visible_in_someday(
    state: &WorkspaceState,
    task: &Task,
    plan: Option<&UserTaskPlan>,
) -> bool {
    if task.is_trashed()
        || task.is_logged()
        || !task.lifecycle.is_open()
        || is_in_archived_heading(state, task)
    {
        return false;
    }
    if effective_planning(plan) != PlanningBucket::Someday {
        return false;
    }
    is_parent_project_open_container(state, task)
}

/// Pure preview of [`midnight_rollover_check`]: returns the updated [`UserTaskPlan`]
/// records that should clear `evening_intent` because their scheduled date is
/// strictly before `local_today` while the task remains uncompleted.
#[must_use]
pub fn plan_midnight_rollover(
    state: &WorkspaceState,
    user_id: UserId,
    local_today: CalendarDate,
    now: Timestamp,
) -> Vec<UserTaskPlan> {
    let mut updated = Vec::new();
    for (_, plan) in user_plans_iter(state, user_id) {
        if !plan.evening_intent {
            continue;
        }
        let PlanningBucket::Scheduled(scheduled_date) = plan.planning else {
            continue;
        };
        if scheduled_date >= local_today {
            continue;
        }
        let Some(task) = state.tasks.get(&plan.task_id) else {
            continue;
        };
        if task.is_trashed() || task.is_logged() || !task.lifecycle.is_open() {
            continue;
        }
        let mut rolled = plan.clone();
        rolled.evening_intent = false;
        rolled.updated_at = now;
        updated.push(rolled);
    }
    updated
}

/// Runs the local midnight rollover check on `state` for `user_id` at `local_today`.
///
/// Clears `evening_intent` to `false` on uncompleted items whose scheduled date
/// is strictly `< local_today` (moving them to daytime Today) while preserving
/// their original overdue scheduled start date and `today_order`. Also clears
/// stale `evening_intent` on open projects scheduled `< local_today`.
///
/// Returns the updated [`UserTaskPlan`] records in deterministic [`TaskId`] order.
pub fn midnight_rollover_check(
    state: &mut WorkspaceState,
    user_id: UserId,
    local_today: CalendarDate,
    now: Timestamp,
) -> Vec<UserTaskPlan> {
    let updated_plans = plan_midnight_rollover(state, user_id, local_today, now);
    for plan in &updated_plans {
        state.user_task_plans.insert(plan.key(), plan.clone());
    }

    for project in state.projects.values_mut() {
        if project.evening_intent
            && project.trashed_at.is_none()
            && project.logged_at.is_none()
            && project.lifecycle.is_open()
            && matches!(project.planning, PlanningBucket::Scheduled(d) if d < local_today)
        {
            project.evening_intent = false;
            project.updated_at = now;
        }
    }

    updated_plans
}

/// Iterates all [`UserTaskPlan`] entries for `user_id` in strictly ascending [`TaskId`] order.
pub(crate) fn user_plans_iter(
    state: &WorkspaceState,
    user_id: UserId,
) -> impl Iterator<Item = (TaskId, &UserTaskPlan)> {
    let start = (user_id, TaskId::from_uuid(Uuid::nil()));
    let end = (user_id, TaskId::from_uuid(Uuid::max()));
    state
        .user_task_plans
        .range(start..=end)
        .map(|((_, task_id), plan)| (*task_id, plan))
}

/// Advances a sorted [`UserTaskPlan`] cursor to match `target_task_id` in O(1) amortized time.
#[inline]
pub(crate) fn advance_plan_cursor<'a, I>(
    cursor: &mut std::iter::Peekable<I>,
    target_task_id: TaskId,
) -> Option<&'a UserTaskPlan>
where
    I: Iterator<Item = (TaskId, &'a UserTaskPlan)>,
{
    while let Some(&(plan_task_id, _)) = cursor.peek() {
        if plan_task_id < target_task_id {
            cursor.next();
        } else if plan_task_id == target_task_id {
            return cursor.next().map(|(_, plan)| plan);
        } else {
            return None;
        }
    }
    None
}

/// Pre-computed per-project active status map for O(1) lookups during single-pass queries.
pub(crate) fn build_project_active_map(
    state: &WorkspaceState,
    local_today: CalendarDate,
) -> HashMap<ProjectId, bool> {
    state
        .projects
        .iter()
        .map(|(&id, project)| (id, is_project_active(project, local_today)))
        .collect()
}

/// Pre-computed set of archived or trashed heading identifiers for O(1) lookups during single-pass queries.
pub(crate) fn build_archived_heading_set(state: &WorkspaceState) -> HashSet<HeadingId> {
    state
        .headings
        .values()
        .filter(|h| h.archived_at.is_some() || h.is_trashed())
        .map(|h| h.id)
        .collect()
}

#[inline]
pub(crate) fn is_in_archived_heading_from_set(
    task: &Task,
    archived_headings: &HashSet<HeadingId>,
) -> bool {
    if archived_headings.is_empty() {
        return false;
    }
    matches!(
        task.parent,
        Some(TaskParent::Project {
            heading_id: Some(heading_id),
            ..
        }) if archived_headings.contains(&heading_id)
    )
}

/// Resolves direct + inherited tags for a [`Task`] using indexed `WorkspaceState` maps.
///
/// Produces identical output to [`crate::tags::resolve_item_tags`] in O(log P + log A) time.
#[must_use]
pub fn resolve_task_tags_indexed(state: &WorkspaceState, task: &Task) -> ResolvedTags {
    let direct = dedup_preserve_order(&task.tag_ids);
    let mut inherited = Vec::new();
    let mut seen = HashSet::new();

    match task.parent {
        None => {}
        Some(TaskParent::Area(area_id)) => {
            if let Some(area) = state.areas.get(&area_id) {
                extend_unique(&mut inherited, &mut seen, &area.tag_ids);
            }
        }
        Some(TaskParent::Project { project_id, .. }) => {
            if let Some(project) = state.projects.get(&project_id) {
                if let Some(area_id) = project.area_id
                    && let Some(area) = state.areas.get(&area_id)
                {
                    extend_unique(&mut inherited, &mut seen, &area.tag_ids);
                }
                extend_unique(&mut inherited, &mut seen, &project.tag_ids);
            }
        }
    }

    ResolvedTags { direct, inherited }
}

/// Resolves direct + inherited tags for a [`Project`] using indexed `WorkspaceState` maps.
#[must_use]
pub fn resolve_project_tags_indexed(state: &WorkspaceState, project: &Project) -> ResolvedTags {
    let direct = dedup_preserve_order(&project.tag_ids);
    let mut inherited = Vec::new();
    let mut seen = HashSet::new();

    if let Some(area_id) = project.area_id
        && let Some(area) = state.areas.get(&area_id)
    {
        extend_unique(&mut inherited, &mut seen, &area.tag_ids);
    }

    ResolvedTags { direct, inherited }
}

/// Pre-expanded hierarchical AND tag filter built once per query via [`expand_tag_groups`].
///
/// Semantics are strictly identical to [`crate::tags::matches_tag_filter`], avoiding
/// redundant tree expansions across thousands of tasks.
#[derive(Debug, Clone)]
pub(crate) struct CompiledTagFilter {
    groups: Vec<HashSet<TagId>>,
}

impl CompiledTagFilter {
    pub(crate) fn new(state: &WorkspaceState, selected_tags: &[TagId]) -> Self {
        if selected_tags.is_empty() {
            return Self { groups: Vec::new() };
        }
        let all_tags: Vec<Tag> = state.tags.values().cloned().collect();
        let expanded = expand_tag_groups(&all_tags, selected_tags);
        let groups = expanded
            .into_iter()
            .map(|group| group.into_iter().collect())
            .collect();
        Self { groups }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    pub(crate) fn matches_task(&self, state: &WorkspaceState, task: &Task) -> bool {
        if self.groups.is_empty() {
            return true;
        }
        let resolved = resolve_task_tags_indexed(state, task);
        self.matches_resolved(&resolved)
    }

    pub(crate) fn matches_project(&self, state: &WorkspaceState, project: &Project) -> bool {
        if self.groups.is_empty() {
            return true;
        }
        let resolved = resolve_project_tags_indexed(state, project);
        self.matches_resolved(&resolved)
    }

    fn matches_resolved(&self, resolved: &ResolvedTags) -> bool {
        self.groups.iter().all(|group| {
            resolved
                .direct
                .iter()
                .chain(resolved.inherited.iter())
                .any(|tag_id| group.contains(tag_id))
        })
    }
}

fn dedup_preserve_order(ids: &[TagId]) -> Vec<TagId> {
    let mut seen = HashSet::with_capacity(ids.len());
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

fn extend_unique(target: &mut Vec<TagId>, seen: &mut HashSet<TagId>, source: &[TagId]) {
    for &id in source {
        if seen.insert(id) {
            target.push(id);
        }
    }
}
