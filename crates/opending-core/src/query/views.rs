//! View query DTOs and single-pass O(N) view builders for Inbox, Today,
//! Upcoming, Anytime, Someday, Logbook, Trash, Area, Project, and Special views.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::calendar::{CalendarDate, Weekday};
use crate::model::{
    AreaId, Heading, HeadingId, LifecycleState, OrderContext, OrderKey, PlanningBucket,
    ProcessingState, Project, ProjectId, RepeatTargetKind, RepeatTemplateId, TagId, Task, TaskId,
    TaskParent, Timestamp, UserId, UserTaskPlan,
};
use crate::query::visibility::{
    CompiledTagFilter, advance_plan_cursor, build_archived_heading_set, build_project_active_map,
    compute_overdue_info, date_warning_for_task, effective_planning, is_evening_eligible,
    is_in_archived_heading_from_set, is_parent_project_active, is_project_active,
    is_visible_in_anytime_with_parent_active, is_visible_in_inbox, is_visible_in_someday,
    is_visible_in_today_with_parent_active, upcoming_deadline_callout_date_with_parent_active,
    upcoming_scheduled_date, user_plans_iter,
};
use crate::reducer::WorkspaceState;
use crate::repeat::{RepeatForecast, forecast_upcoming};
use crate::tags::expand_tag_descendants;
use crate::wire::DateWarning;

/// Default forecast window (in days starting from `local_today + 1`) for Upcoming repeat previews.
pub const DEFAULT_UPCOMING_FORECAST_DAYS: u16 = 90;

/// Number of individual daily buckets rendered at the top of Upcoming (`local_today + 1 ..= +7`).
pub const UPCOMING_DAILY_WINDOW_DAYS: usize = 7;

/// Target view requested by [`ViewQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "view", rename_all = "snake_case")]
pub enum ViewKind {
    /// Capture Inbox view.
    Inbox,
    /// Personal Today view (Daytime + This Evening).
    Today,
    /// Future schedule view (7-day blocks + monthly horizon).
    Upcoming,
    /// Active tasks view (overlaps Today with yellow-star indicator).
    Anytime,
    /// Deferred Someday tasks and projects.
    Someday,
    /// Archived Logbook items.
    Logbook,
    /// Recoverable Trash items.
    Trash,
    /// Single Area detail view.
    Area {
        /// Target area identifier.
        area_id: AreaId,
    },
    /// Single Project detail view.
    Project {
        /// Target project identifier.
        project_id: ProjectId,
    },
    /// Special view: items scheduled or due tomorrow (`local_today + 1`).
    Tomorrow,
    /// Special view: all open items with deadlines sorted chronologically.
    Deadlines,
    /// Special view: all repeat templates and active materialized occurrences.
    Repeating,
    /// Special view: all open projects partitioned by planning state.
    AllProjects,
    /// Special view: all archived/logged projects.
    LoggedProjects,
    /// Special view: global tag view expanding `tag_id` and all its descendants.
    GlobalTag {
        /// Root tag identifier.
        tag_id: TagId,
    },
}

/// Lifecycle filter for the Logbook view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogbookFilter {
    /// Show both completed and canceled logged items.
    #[default]
    All,
    /// Show only completed logged items.
    Completed,
    /// Show only canceled logged items.
    Canceled,
}

impl LogbookFilter {
    #[inline]
    fn matches(self, lifecycle: LifecycleState) -> bool {
        match self {
            Self::All => true,
            Self::Completed => matches!(lifecycle, LifecycleState::Completed { .. }),
            Self::Canceled => matches!(lifecycle, LifecycleState::Canceled { .. }),
        }
    }
}

/// Read-only external calendar event slotted into an Upcoming day bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarAgendaEvent {
    /// Stable external event identifier.
    pub id: String,
    /// Calendar date on which the event occurs.
    pub date: CalendarDate,
    /// Event display title.
    pub title: String,
    /// Optional start time label (e.g. `"09:30"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    /// Optional end time label (e.g. `"10:30"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
    /// Whether this event spans the entire day.
    #[serde(default)]
    pub all_day: bool,
    /// Optional calendar source name (e.g. `"Work"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar_name: Option<String>,
}

/// Query specification passed to [`crate::query::evaluate_view`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewQuery {
    /// Target smart list, container, or special view.
    pub kind: ViewKind,
    /// Optional multi-tag AND filter (each tag expands hierarchically to descendants).
    #[serde(default)]
    pub tag_filter: Vec<TagId>,
    /// When `true`, Today view groups tasks by parent Project/Area instead of flat order.
    #[serde(default)]
    pub group_today_by_project: bool,
    /// Lifecycle filter applied to [`ViewKind::Logbook`].
    #[serde(default)]
    pub logbook_filter: LogbookFilter,
    /// Task IDs processed out of Inbox during the current session (for Inbox counter metadata).
    #[serde(default)]
    pub processed_in_session_ids: Vec<TaskId>,
    /// Optional read-only calendar agenda items slotted into Upcoming day buckets.
    #[serde(default)]
    pub calendar_agenda: Vec<CalendarAgendaEvent>,
    /// Optional Upcoming repeat forecast horizon in days (defaults to [`DEFAULT_UPCOMING_FORECAST_DAYS`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upcoming_forecast_days: Option<u16>,
    /// Optional local timezone offset from UTC in minutes for timestamp-to-day checks (default `0`).
    #[serde(default)]
    pub utc_offset_minutes: i32,
}

impl ViewQuery {
    /// Creates a [`ViewQuery`] for `kind` with default options.
    #[must_use]
    pub fn new(kind: ViewKind) -> Self {
        Self {
            kind,
            tag_filter: Vec::new(),
            group_today_by_project: false,
            logbook_filter: LogbookFilter::All,
            processed_in_session_ids: Vec::new(),
            calendar_agenda: Vec::new(),
            upcoming_forecast_days: None,
            utc_offset_minutes: 0,
        }
    }

    /// Attaches a multi-tag AND filter to this query.
    #[must_use]
    pub fn with_tags(mut self, tag_filter: Vec<TagId>) -> Self {
        self.tag_filter = tag_filter;
        self
    }

    /// Toggles grouped-by-project rendering for the Today view.
    #[must_use]
    pub fn with_today_grouped(mut self, grouped: bool) -> Self {
        self.group_today_by_project = grouped;
        self
    }

    /// Sets the lifecycle filter for the Logbook view.
    #[must_use]
    pub fn with_logbook_filter(mut self, filter: LogbookFilter) -> Self {
        self.logbook_filter = filter;
        self
    }

    /// Supplies session-processed task IDs for Inbox metadata.
    #[must_use]
    pub fn with_processed_in_session(mut self, ids: Vec<TaskId>) -> Self {
        self.processed_in_session_ids = ids;
        self
    }

    /// Supplies read-only calendar agenda events for the Upcoming view.
    #[must_use]
    pub fn with_calendar_agenda(mut self, events: Vec<CalendarAgendaEvent>) -> Self {
        self.calendar_agenda = events;
        self
    }

    /// Sets the repeat forecast window (in days) for the Upcoming view.
    #[must_use]
    pub fn with_upcoming_forecast_days(mut self, days: u16) -> Self {
        self.upcoming_forecast_days = Some(days);
        self
    }

    /// Sets the local UTC offset in minutes for manual-logging "completed today" checks.
    #[must_use]
    pub fn with_utc_offset_minutes(mut self, offset_minutes: i32) -> Self {
        self.utc_offset_minutes = offset_minutes;
        self
    }
}

/// Projected task row returned inside view payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskViewItem {
    /// Task identifier.
    pub task_id: TaskId,
    /// Task title.
    pub title: String,
    /// Optional structural parent (`Area` or `Project` + optional `Heading`).
    pub parent: Option<TaskParent>,
    /// Effective personal planning bucket for the querying user.
    pub planning: PlanningBucket,
    /// Whether the task is flagged for "This Evening" on `local_today`.
    pub evening_intent: bool,
    /// Optional hard calendar deadline.
    pub deadline: Option<CalendarDate>,
    /// Optional effort estimate in minutes.
    pub effort_minutes: Option<u16>,
    /// Lifecycle state (`Open`, `Completed`, or `Canceled`).
    pub lifecycle: LifecycleState,
    /// Yellow-star indicator: `true` when this task also surfaces in Today.
    pub is_in_today: bool,
    /// Maximum overdue days across scheduled start and deadline, if overdue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days_overdue: Option<u32>,
    /// Days past scheduled start date, if strictly before `local_today`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_days_overdue: Option<u32>,
    /// Days past deadline, if strictly before `local_today`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_days_overdue: Option<u32>,
    /// Non-blocking `start_after_deadline` warning if `start > deadline`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_warning: Option<DateWarning>,
    /// Whether this task was materialized from a repeat template.
    pub is_repeat_occurrence: bool,
    /// Whether this task has non-empty Markdown notes.
    pub has_notes: bool,
    /// Total checklist item count attached to this task.
    pub checklist_total: u32,
    /// Completed checklist item count attached to this task.
    pub checklist_completed: u32,
}

/// Completion progress statistics for a [`Project`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectProgress {
    /// Number of non-trashed completed tasks in the project.
    pub completed: u32,
    /// Number of non-trashed open tasks in the project.
    pub open: u32,
    /// Number of non-trashed canceled tasks in the project.
    pub canceled: u32,
    /// Denominator (`completed + open`) used for the progress pie chart.
    pub total: u32,
    /// Completion ratio in `0.0..=1.0` (`0.0` when `total == 0`).
    pub ratio: f64,
}

impl ProjectProgress {
    /// Computes completion progress from counts.
    #[must_use]
    pub fn from_counts(completed: u32, open: u32, canceled: u32) -> Self {
        let total = completed + open;
        let ratio = if total == 0 {
            0.0
        } else {
            f64::from(completed) / f64::from(total)
        };
        Self {
            completed,
            open,
            canceled,
            total,
            ratio,
        }
    }
}

/// Compact summary row for a [`Project`] inside list/container views.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectSummary {
    /// Project identifier.
    pub project_id: ProjectId,
    /// Project title.
    pub title: String,
    /// Optional owning Area identifier.
    pub area_id: Option<AreaId>,
    /// Planning bucket.
    pub planning: PlanningBucket,
    /// Optional hard deadline.
    pub deadline: Option<CalendarDate>,
    /// Lifecycle state.
    pub lifecycle: LifecycleState,
    /// Completion progress statistics.
    pub progress: ProjectProgress,
}

/// Group header identifying a parent container (`Loose`, `Area`, or `Project`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupHeader {
    /// Unparented / loose tasks.
    Loose,
    /// Direct tasks belonging to an Area.
    Area {
        /// Area identifier.
        area_id: AreaId,
        /// Area display name.
        name: String,
    },
    /// Tasks belonging to a Project.
    Project {
        /// Project identifier.
        project_id: ProjectId,
        /// Project title.
        title: String,
        /// Optional owning Area identifier.
        area_id: Option<AreaId>,
    },
}

/// Grouped task list used by Anytime and grouped Today views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskGroup {
    /// Container identity for this group.
    pub header: GroupHeader,
    /// Ordered tasks inside this group.
    pub tasks: Vec<TaskViewItem>,
}

/// Target entity for a deadline callout in Upcoming / Tomorrow views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeadlineTarget {
    /// Task deadline callout.
    Task(TaskId),
    /// Project deadline callout.
    Project(ProjectId),
}

/// Deadline-due callout pill surfaced on an Upcoming or Tomorrow date bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadlineCallout {
    /// Entity carrying this deadline.
    pub target: DeadlineTarget,
    /// Display title of the task or project.
    pub title: String,
    /// Calendar date on which the deadline falls.
    pub deadline: CalendarDate,
}

/// Single day bucket within Upcoming's next-7-days window (`local_today + 1 ..= +7`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpcomingDayBucket {
    /// Calendar date of this bucket.
    pub date: CalendarDate,
    /// Day of the week.
    pub weekday: Weekday,
    /// Tasks scheduled to start on `date`.
    pub tasks: Vec<TaskViewItem>,
    /// Projects scheduled to start on `date`.
    pub projects: Vec<ProjectSummary>,
    /// Deadline-due callout pills on `date`.
    pub deadline_callouts: Vec<DeadlineCallout>,
    /// Dashed non-materialized repeating forecasts on `date`.
    pub repeat_forecasts: Vec<RepeatForecast>,
    /// Read-only calendar agenda events slotted for `date`.
    pub calendar_events: Vec<CalendarAgendaEvent>,
    /// `true` when all slots are empty (enables `v60` inline day folding).
    pub is_clear: bool,
}

/// Monthly horizon bucket in Upcoming for dates strictly after `local_today + 7`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpcomingMonthBucket {
    /// Calendar year.
    pub year: i32,
    /// Calendar month (`1..=12`).
    pub month: u8,
    /// Tasks scheduled in `(year, month)` sorted by scheduled date ascending.
    pub tasks: Vec<TaskViewItem>,
    /// Projects scheduled to start in `(year, month)`.
    pub projects: Vec<ProjectSummary>,
    /// Deadline-due callouts falling in `(year, month)`.
    pub deadline_callouts: Vec<DeadlineCallout>,
    /// Repeating forecasts falling in `(year, month)`.
    pub repeat_forecasts: Vec<RepeatForecast>,
}

/// Section heading inside a [`ProjectView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadingSection {
    /// Heading identifier.
    pub heading_id: HeadingId,
    /// Section title.
    pub title: String,
    /// Active tasks filed under this heading.
    pub tasks: Vec<TaskViewItem>,
}

/// Archived section heading inside a [`ProjectView`], preserving all its tucked tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedHeadingSection {
    /// Heading identifier.
    pub heading_id: HeadingId,
    /// Section title.
    pub title: String,
    /// Archive timestamp (UTC epoch ms).
    pub archived_at: Timestamp,
    /// Non-trashed, non-logged tasks tucked inside this archived heading.
    pub tasks: Vec<TaskViewItem>,
}

/// Summary row for a [`crate::model::RepeatTemplate`] in [`RepeatingView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeatTemplateSummary {
    /// Repeat template identifier.
    pub template_id: RepeatTemplateId,
    /// Prototype title.
    pub title: String,
    /// Target entity kind (`Task` or `Project`).
    pub target_kind: RepeatTargetKind,
    /// Whether generation is paused.
    pub paused: bool,
    /// Whether generation has been permanently stopped.
    pub stopped: bool,
    /// Next forecasted occurrence date on or after `local_today`, if active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_occurrence: Option<CalendarDate>,
}

/// Inbox view payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxView {
    /// Ordered unprocessed Inbox tasks.
    pub tasks: Vec<TaskViewItem>,
    /// Number of tasks processed out of Inbox during the current session.
    pub processed_in_session_count: usize,
    /// Total remaining Inbox task count.
    pub total_count: usize,
}

impl InboxView {
    /// Returns Inbox task IDs in display order.
    #[must_use]
    pub fn task_ids(&self) -> Vec<TaskId> {
        self.tasks.iter().map(|t| t.task_id).collect()
    }
}

/// Today view payload (Daytime + This Evening split, effort totals, optional grouping).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodayView {
    /// Daytime Today tasks (excluding This Evening).
    pub daytime: Vec<TaskViewItem>,
    /// This Evening subset (`evening_intent == true && scheduled == local_today`).
    pub evening: Vec<TaskViewItem>,
    /// Total effort minutes across all visible Today tasks.
    pub total_effort_minutes: u32,
    /// Remaining effort minutes across open Today tasks.
    pub remaining_effort_minutes: u32,
    /// Whether grouped-by-project mode was requested.
    pub grouped: bool,
    /// Daytime tasks grouped by parent Project/Area (populated when `grouped == true`).
    pub daytime_groups: Vec<TaskGroup>,
    /// Evening tasks grouped by parent Project/Area (populated when `grouped == true`).
    pub evening_groups: Vec<TaskGroup>,
    /// Non-blocking `start_after_deadline` warnings for Today items.
    pub warnings: Vec<DateWarning>,
}

impl TodayView {
    /// Returns all Today task IDs (daytime followed by evening).
    #[must_use]
    pub fn all_task_ids(&self) -> Vec<TaskId> {
        self.daytime
            .iter()
            .chain(self.evening.iter())
            .map(|t| t.task_id)
            .collect()
    }

    /// Returns This Evening task IDs in display order.
    #[must_use]
    pub fn evening_task_ids(&self) -> Vec<TaskId> {
        self.evening.iter().map(|t| t.task_id).collect()
    }
}

/// Upcoming view payload (7-day buckets + monthly horizon buckets).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpcomingView {
    /// Next 7 calendar days (`local_today + 1` through `local_today + 7`).
    pub days: Vec<UpcomingDayBucket>,
    /// Future horizon grouped by `(year, month)` for dates strictly after `local_today + 7`.
    pub months: Vec<UpcomingMonthBucket>,
    /// Non-blocking `start_after_deadline` warnings for Upcoming scheduled tasks.
    pub warnings: Vec<DateWarning>,
}

impl UpcomingView {
    /// Returns all future-scheduled task IDs across the 7-day window and monthly horizon.
    #[must_use]
    pub fn scheduled_task_ids(&self) -> Vec<TaskId> {
        self.days
            .iter()
            .flat_map(|d| d.tasks.iter())
            .chain(self.months.iter().flat_map(|m| m.tasks.iter()))
            .map(|t| t.task_id)
            .collect()
    }
}

/// Anytime view payload (loose tasks first, then non-empty parent groups in sidebar order).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnytimeView {
    /// Loose tasks (`parent == None`) displayed first.
    pub loose_tasks: Vec<TaskViewItem>,
    /// Non-empty parent groups in sidebar order (loose projects, then areas & their projects).
    pub groups: Vec<TaskGroup>,
    /// Subset of Anytime task IDs displaying Today's yellow-star indicator (`is_in_today == true`).
    pub yellow_star_task_ids: Vec<TaskId>,
}

impl AnytimeView {
    /// Returns all Anytime task IDs in display order (loose tasks first, then groups).
    #[must_use]
    pub fn all_task_ids(&self) -> Vec<TaskId> {
        self.loose_tasks
            .iter()
            .chain(self.groups.iter().flat_map(|g| g.tasks.iter()))
            .map(|t| t.task_id)
            .collect()
    }
}

/// Someday view payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SomedayView {
    /// Tasks with personal planning set to `Someday`.
    pub tasks: Vec<TaskViewItem>,
    /// Projects with planning set to `Someday`.
    pub projects: Vec<ProjectSummary>,
}

impl SomedayView {
    /// Returns Someday task IDs in display order.
    #[must_use]
    pub fn task_ids(&self) -> Vec<TaskId> {
        self.tasks.iter().map(|t| t.task_id).collect()
    }
}

/// Logbook view payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogbookView {
    /// Active lifecycle filter (`All`, `Completed`, or `Canceled`).
    pub filter: LogbookFilter,
    /// Logged non-trashed tasks ordered by `logged_at` descending.
    pub tasks: Vec<TaskViewItem>,
    /// Logged non-trashed projects ordered by `logged_at` descending.
    pub projects: Vec<ProjectSummary>,
}

/// Summary row for a trashed [`crate::model::Heading`] in [`TrashView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashedHeadingSummary {
    /// Heading identifier.
    pub heading_id: HeadingId,
    /// Owning project identifier.
    pub project_id: ProjectId,
    /// Owning project title, if the project still exists.
    pub project_title: Option<String>,
    /// Heading title.
    pub title: String,
    /// Optional archive timestamp (UTC epoch ms).
    pub archived_at: Option<Timestamp>,
    /// Trash timestamp (UTC epoch ms).
    pub trashed_at: Timestamp,
}

/// Trash view payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrashView {
    /// Trashed tasks ordered by `trashed_at` descending.
    pub tasks: Vec<TaskViewItem>,
    /// Trashed projects ordered by `trashed_at` descending.
    pub projects: Vec<ProjectSummary>,
    /// Trashed headings ordered by `trashed_at` descending.
    #[serde(default)]
    pub headings: Vec<TrashedHeadingSummary>,
}

/// Area detail view payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AreaView {
    /// Requested Area identifier.
    pub area_id: AreaId,
    /// Area display name (empty if not found).
    pub name: String,
    /// Whether the Area exists in state.
    pub found: bool,
    /// Active projects inside this Area.
    pub active_projects: Vec<ProjectSummary>,
    /// Someday or future-scheduled projects inside this Area.
    pub later_projects: Vec<ProjectSummary>,
    /// Active direct tasks belonging to this Area.
    pub tasks: Vec<TaskViewItem>,
    /// Someday or future-scheduled direct tasks belonging to this Area.
    pub later_tasks: Vec<TaskViewItem>,
}

/// Project detail view payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectView {
    /// Requested Project identifier.
    pub project_id: ProjectId,
    /// Project title (empty if not found).
    pub title: String,
    /// Project Markdown notes.
    pub notes: String,
    /// Whether the Project exists in state.
    pub found: bool,
    /// Project planning bucket.
    pub planning: PlanningBucket,
    /// Optional project deadline.
    pub deadline: Option<CalendarDate>,
    /// Project lifecycle state.
    pub lifecycle: LifecycleState,
    /// Active tasks in the project not assigned to a heading.
    pub unheaded_tasks: Vec<TaskViewItem>,
    /// Non-archived headings with their active tasks.
    pub headings: Vec<HeadingSection>,
    /// Archived headings with their tucked tasks.
    #[serde(default)]
    pub archived_headings: Vec<ArchivedHeadingSection>,
    /// Collapsible "Later" / inactive tasks (Someday/future tasks, or all deferred children of a Someday/future project).
    pub later_tasks: Vec<TaskViewItem>,
    /// Completion progress pie-chart statistics.
    pub progress: ProjectProgress,
}

/// Special Tomorrow view payload (`local_today + 1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TomorrowView {
    /// Calendar date for tomorrow (`local_today + 1`).
    pub date: CalendarDate,
    /// Tasks scheduled for tomorrow.
    pub tasks: Vec<TaskViewItem>,
    /// Deadline callouts due tomorrow.
    pub deadline_callouts: Vec<DeadlineCallout>,
    /// Repeating forecasts landing on tomorrow.
    pub repeat_forecasts: Vec<RepeatForecast>,
}

/// Special Deadlines view payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeadlinesView {
    /// Open tasks with deadlines sorted ascending by deadline.
    pub tasks: Vec<TaskViewItem>,
    /// Open projects with deadlines sorted ascending by deadline.
    pub projects: Vec<ProjectSummary>,
}

/// Special Repeating view payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeatingView {
    /// All repeat templates with lifecycle status and next projected occurrence.
    pub templates: Vec<RepeatTemplateSummary>,
    /// Active materialized repeat occurrence tasks.
    pub occurrences: Vec<TaskViewItem>,
}

/// Special All Projects view payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AllProjectsView {
    /// Active open projects.
    pub active_projects: Vec<ProjectSummary>,
    /// Someday open projects.
    pub someday_projects: Vec<ProjectSummary>,
    /// Future-scheduled open projects.
    pub scheduled_projects: Vec<ProjectSummary>,
}

/// Special Logged Projects view payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoggedProjectsView {
    /// Logged non-trashed projects ordered by `logged_at` descending.
    pub projects: Vec<ProjectSummary>,
}

/// Special Global Tag view payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlobalTagView {
    /// Requested root tag identifier.
    pub tag_id: TagId,
    /// Display name of the root tag, if present in state.
    pub tag_name: Option<String>,
    /// Root tag plus all recursive descendant tag IDs.
    pub expanded_tag_ids: Vec<TagId>,
    /// Matching active tasks (direct or inherited tag match, respecting any extra `tag_filter`).
    pub tasks: Vec<TaskViewItem>,
    /// Matching active projects.
    pub projects: Vec<ProjectSummary>,
}

/// Tagged view output returned by [`crate::query::evaluate_view`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "view", rename_all = "snake_case")]
pub enum ViewResult {
    /// Inbox view result.
    Inbox(InboxView),
    /// Today view result.
    Today(TodayView),
    /// Upcoming view result.
    Upcoming(UpcomingView),
    /// Anytime view result.
    Anytime(AnytimeView),
    /// Someday view result.
    Someday(SomedayView),
    /// Logbook view result.
    Logbook(LogbookView),
    /// Trash view result.
    Trash(TrashView),
    /// Area view result.
    Area(AreaView),
    /// Project view result.
    Project(ProjectView),
    /// Tomorrow special view result.
    Tomorrow(TomorrowView),
    /// Deadlines special view result.
    Deadlines(DeadlinesView),
    /// Repeating special view result.
    Repeating(RepeatingView),
    /// All Projects special view result.
    AllProjects(AllProjectsView),
    /// Logged Projects special view result.
    LoggedProjects(LoggedProjectsView),
    /// Global Tag special view result.
    GlobalTag(GlobalTagView),
}

/// High-level sidebar badge counts and workspace inspection summary computed in a single O(N) pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    /// Number of unprocessed tasks in Inbox.
    pub inbox_count: usize,
    /// Number of tasks visible in Today (Daytime + Evening).
    pub today_count: usize,
    /// Number of tasks visible in This Evening.
    pub evening_count: usize,
    /// Number of tasks visible in Anytime.
    pub anytime_count: usize,
    /// Number of future-scheduled tasks in Upcoming.
    pub upcoming_count: usize,
    /// Number of Someday tasks.
    pub someday_task_count: usize,
    /// Number of Someday projects.
    pub someday_project_count: usize,
    /// Number of logged tasks.
    pub logbook_task_count: usize,
    /// Number of trashed tasks.
    pub trash_task_count: usize,
    /// Number of active projects visible in the sidebar.
    pub active_sidebar_project_count: usize,
    /// Total count of non-blocking `start_after_deadline` warnings.
    pub warning_count: usize,
}

/// Computes sidebar badge counts and workspace summary in a single O(N) pass.
#[must_use]
pub fn inspect_workspace(
    state: &WorkspaceState,
    user_id: UserId,
    local_today: CalendarDate,
    utc_offset_minutes: i32,
) -> WorkspaceSummary {
    let mut summary = WorkspaceSummary::default();
    let project_active = build_project_active_map(state, local_today);
    let archived_headings = build_archived_heading_set(state);

    for project in state.projects.values() {
        if project.trashed_at.is_some()
            || project.logged_at.is_some()
            || !project.lifecycle.is_open()
        {
            continue;
        }
        if is_project_active(project, local_today) {
            summary.active_sidebar_project_count += 1;
        } else if project.planning == PlanningBucket::Someday {
            summary.someday_project_count += 1;
        }
    }

    let mut plan_iter = user_plans_iter(state, user_id).peekable();
    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        if task.is_trashed() {
            summary.trash_task_count += 1;
            continue;
        }
        if task.is_logged() {
            summary.logbook_task_count += 1;
            continue;
        }
        if is_in_archived_heading_from_set(task, &archived_headings) {
            continue;
        }

        let parent_active = parent_active_from_map(task, &project_active);
        if is_visible_in_inbox(task, plan) {
            summary.inbox_count += 1;
        }
        if is_visible_in_today_with_parent_active(
            task,
            plan,
            parent_active,
            local_today,
            utc_offset_minutes,
        ) {
            summary.today_count += 1;
            if is_evening_eligible(plan, local_today) {
                summary.evening_count += 1;
            }
        }
        if is_visible_in_anytime_with_parent_active(task, plan, parent_active, local_today) {
            summary.anytime_count += 1;
        }
        if upcoming_scheduled_date(task, plan, local_today).is_some() {
            summary.upcoming_count += 1;
        }
        if is_visible_in_someday(state, task, plan) {
            summary.someday_task_count += 1;
        }
        if date_warning_for_task(task, plan).is_some() {
            summary.warning_count += 1;
        }
    }

    summary
}

/// Evaluates `query` against `state` for `user_id` on `local_today`.
#[must_use]
pub fn build_view(
    state: &WorkspaceState,
    user_id: UserId,
    query: &ViewQuery,
    local_today: CalendarDate,
) -> ViewResult {
    let tag_filter = CompiledTagFilter::new(state, &query.tag_filter);
    match query.kind {
        ViewKind::Inbox => {
            ViewResult::Inbox(build_inbox(state, user_id, query, &tag_filter, local_today))
        }
        ViewKind::Today => {
            ViewResult::Today(build_today(state, user_id, query, &tag_filter, local_today))
        }
        ViewKind::Upcoming => ViewResult::Upcoming(build_upcoming(
            state,
            user_id,
            query,
            &tag_filter,
            local_today,
        )),
        ViewKind::Anytime => ViewResult::Anytime(build_anytime(
            state,
            user_id,
            query,
            &tag_filter,
            local_today,
        )),
        ViewKind::Someday => ViewResult::Someday(build_someday(
            state,
            user_id,
            query,
            &tag_filter,
            local_today,
        )),
        ViewKind::Logbook => ViewResult::Logbook(build_logbook(
            state,
            user_id,
            query,
            &tag_filter,
            local_today,
        )),
        ViewKind::Trash => ViewResult::Trash(build_trash(state, user_id, &tag_filter, local_today)),
        ViewKind::Area { area_id } => ViewResult::Area(build_area(
            state,
            user_id,
            area_id,
            query,
            &tag_filter,
            local_today,
        )),
        ViewKind::Project { project_id } => ViewResult::Project(build_project(
            state,
            user_id,
            project_id,
            query,
            &tag_filter,
            local_today,
        )),
        ViewKind::Tomorrow => ViewResult::Tomorrow(build_tomorrow(
            state,
            user_id,
            query,
            &tag_filter,
            local_today,
        )),
        ViewKind::Deadlines => ViewResult::Deadlines(build_deadlines(
            state,
            user_id,
            query,
            &tag_filter,
            local_today,
        )),
        ViewKind::Repeating => ViewResult::Repeating(build_repeating(
            state,
            user_id,
            query,
            &tag_filter,
            local_today,
        )),
        ViewKind::AllProjects => {
            ViewResult::AllProjects(build_all_projects(state, &tag_filter, local_today))
        }
        ViewKind::LoggedProjects => {
            ViewResult::LoggedProjects(build_logged_projects(state, &tag_filter))
        }
        ViewKind::GlobalTag { tag_id } => {
            ViewResult::GlobalTag(build_global_tag(state, user_id, tag_id, query, local_today))
        }
    }
}

// ============================================================================
// Internal Builders (all strictly O(N) without nested O(N^2) scans)
// ============================================================================

#[inline]
fn parent_active_from_map(task: &Task, project_active: &HashMap<ProjectId, bool>) -> bool {
    match task.parent {
        None | Some(TaskParent::Area(_)) => true,
        Some(TaskParent::Project { project_id, .. }) => {
            project_active.get(&project_id).copied().unwrap_or(false)
        }
    }
}

fn build_checklist_counts(state: &WorkspaceState) -> HashMap<TaskId, (u32, u32)> {
    if state.checklist_items.is_empty() {
        return HashMap::new();
    }
    let mut counts: HashMap<TaskId, (u32, u32)> = HashMap::new();
    for item in state.checklist_items.values() {
        let entry = counts.entry(item.task_id).or_insert((0, 0));
        entry.0 += 1;
        if item.completed {
            entry.1 += 1;
        }
    }
    counts
}

fn build_project_progress_map(state: &WorkspaceState) -> HashMap<ProjectId, ProjectProgress> {
    let mut raw: HashMap<ProjectId, (u32, u32, u32)> = HashMap::with_capacity(state.projects.len());
    for task in state.tasks.values() {
        if task.is_trashed() {
            continue;
        }
        if let Some(TaskParent::Project { project_id, .. }) = task.parent {
            let entry = raw.entry(project_id).or_insert((0, 0, 0));
            match task.lifecycle {
                LifecycleState::Completed { .. } => entry.0 += 1,
                LifecycleState::Open => entry.1 += 1,
                LifecycleState::Canceled { .. } => entry.2 += 1,
            }
        }
    }
    raw.into_iter()
        .map(|(pid, (c, o, x))| (pid, ProjectProgress::from_counts(c, o, x)))
        .collect()
}

fn build_project_summary(
    project: &Project,
    progress_map: &HashMap<ProjectId, ProjectProgress>,
) -> ProjectSummary {
    ProjectSummary {
        project_id: project.id,
        title: project.title.clone(),
        area_id: project.area_id,
        planning: project.planning,
        deadline: project.deadline,
        lifecycle: project.lifecycle,
        progress: progress_map.get(&project.id).copied().unwrap_or_default(),
    }
}

fn context_order_map(state: &WorkspaceState, context: OrderContext) -> HashMap<Uuid, &OrderKey> {
    let start = (context, Uuid::nil());
    let end = (context, Uuid::max());
    state
        .order_entries
        .range(start..=end)
        .map(|((_, item_id), entry)| (*item_id, &entry.position))
        .collect()
}

fn make_task_item(
    task: &Task,
    plan: Option<&UserTaskPlan>,
    is_in_today: bool,
    local_today: CalendarDate,
    checklists: &HashMap<TaskId, (u32, u32)>,
) -> TaskViewItem {
    let overdue = compute_overdue_info(task, plan, local_today);
    let (checklist_total, checklist_completed) =
        checklists.get(&task.id).copied().unwrap_or((0, 0));

    TaskViewItem {
        task_id: task.id,
        title: task.title.clone(),
        parent: task.parent,
        planning: effective_planning(plan),
        evening_intent: is_evening_eligible(plan, local_today),
        deadline: task.deadline,
        effort_minutes: task.effort_minutes,
        lifecycle: task.lifecycle,
        is_in_today,
        days_overdue: overdue.days_overdue,
        start_days_overdue: overdue.start_days_overdue,
        deadline_days_overdue: overdue.deadline_days_overdue,
        date_warning: date_warning_for_task(task, plan),
        is_repeat_occurrence: task.repeat_occurrence.is_some(),
        has_notes: !task.notes.is_empty(),
        checklist_total,
        checklist_completed,
    }
}

type OrderedTaskRow<'a> = (Option<&'a OrderKey>, i64, TaskViewItem);

fn sort_by_order_key(items: &mut [OrderedTaskRow<'_>]) {
    items.sort_by(|a, b| match (a.0, b.0) {
        (Some(ka), Some(kb)) => ka
            .cmp(kb)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.task_id.cmp(&b.2.task_id)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.1.cmp(&b.1).then_with(|| a.2.task_id.cmp(&b.2.task_id)),
    });
}

fn build_inbox(
    state: &WorkspaceState,
    user_id: UserId,
    query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> InboxView {
    let archived_headings = build_archived_heading_set(state);
    let checklists = build_checklist_counts(state);
    let order_map = context_order_map(state, OrderContext::Inbox);
    let mut plan_iter = user_plans_iter(state, user_id).peekable();
    let mut rows = Vec::new();

    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        if is_in_archived_heading_from_set(task, &archived_headings) {
            continue;
        }
        if !is_visible_in_inbox(task, plan) {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }
        let is_today = is_visible_in_today_with_parent_active(
            task,
            plan,
            true,
            local_today,
            query.utc_offset_minutes,
        );
        let item = make_task_item(task, plan, is_today, local_today, &checklists);
        let key = order_map.get(&task_id.as_uuid()).copied();
        rows.push((key, task.created_at.as_millis(), item));
    }

    sort_by_order_key(&mut rows);
    let tasks: Vec<TaskViewItem> = rows.into_iter().map(|(_, _, item)| item).collect();
    let total_count = tasks.len();

    let mut seen_processed = HashSet::new();
    let mut processed_in_session_count = 0usize;
    for &id in &query.processed_in_session_ids {
        if !seen_processed.insert(id) {
            continue;
        }
        if let Some(task) = state.tasks.get(&id)
            && !task.is_trashed()
            && task.processing == ProcessingState::Processed
        {
            processed_in_session_count += 1;
        }
    }

    InboxView {
        tasks,
        processed_in_session_count,
        total_count,
    }
}

fn build_today(
    state: &WorkspaceState,
    user_id: UserId,
    query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> TodayView {
    let project_active = build_project_active_map(state, local_today);
    let archived_headings = build_archived_heading_set(state);
    let checklists = build_checklist_counts(state);
    let order_map = context_order_map(state, OrderContext::PersonalToday(user_id));
    let mut plan_iter = user_plans_iter(state, user_id).peekable();

    let mut daytime_rows = Vec::new();
    let mut evening_rows = Vec::new();
    let mut total_effort_minutes = 0u32;
    let mut remaining_effort_minutes = 0u32;
    let mut warnings = Vec::new();

    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        if is_in_archived_heading_from_set(task, &archived_headings) {
            continue;
        }
        let parent_active = parent_active_from_map(task, &project_active);
        if !is_visible_in_today_with_parent_active(
            task,
            plan,
            parent_active,
            local_today,
            query.utc_offset_minutes,
        ) {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }

        if let Some(effort) = task.effort_minutes {
            total_effort_minutes += u32::from(effort);
            if task.lifecycle.is_open() {
                remaining_effort_minutes += u32::from(effort);
            }
        }

        let item = make_task_item(task, plan, true, local_today, &checklists);
        if let Some(warning) = &item.date_warning {
            warnings.push(warning.clone());
        }

        let key = order_map
            .get(&task_id.as_uuid())
            .copied()
            .or_else(|| plan.and_then(|p| p.today_order.as_ref()));
        let row = (key, task.created_at.as_millis(), item);

        if is_evening_eligible(plan, local_today) {
            evening_rows.push(row);
        } else {
            daytime_rows.push(row);
        }
    }

    sort_by_order_key(&mut daytime_rows);
    sort_by_order_key(&mut evening_rows);

    let daytime: Vec<TaskViewItem> = daytime_rows.into_iter().map(|(_, _, item)| item).collect();
    let evening: Vec<TaskViewItem> = evening_rows.into_iter().map(|(_, _, item)| item).collect();

    let (daytime_groups, evening_groups) = if query.group_today_by_project {
        (
            group_items_by_sidebar_parent(state, &daytime, local_today, true),
            group_items_by_sidebar_parent(state, &evening, local_today, true),
        )
    } else {
        (Vec::new(), Vec::new())
    };

    TodayView {
        daytime,
        evening,
        total_effort_minutes,
        remaining_effort_minutes,
        grouped: query.group_today_by_project,
        daytime_groups,
        evening_groups,
        warnings,
    }
}

fn build_upcoming(
    state: &WorkspaceState,
    user_id: UserId,
    query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> UpcomingView {
    let project_active = build_project_active_map(state, local_today);
    let archived_headings = build_archived_heading_set(state);
    let progress_map = build_project_progress_map(state);
    let checklists = build_checklist_counts(state);

    let mut day_buckets: Vec<UpcomingDayBucket> = Vec::with_capacity(UPCOMING_DAILY_WINDOW_DAYS);
    let mut day_index: HashMap<CalendarDate, usize> =
        HashMap::with_capacity(UPCOMING_DAILY_WINDOW_DAYS);

    for offset in 1..=UPCOMING_DAILY_WINDOW_DAYS {
        if let Ok(date) = local_today.add_days(offset as i32) {
            day_index.insert(date, day_buckets.len());
            day_buckets.push(UpcomingDayBucket {
                date,
                weekday: date.weekday(),
                tasks: Vec::new(),
                projects: Vec::new(),
                deadline_callouts: Vec::new(),
                repeat_forecasts: Vec::new(),
                calendar_events: Vec::new(),
                is_clear: true,
            });
        }
    }

    let window_start = day_buckets.first().map(|b| b.date);
    let window_end = day_buckets.last().map(|b| b.date);

    // Monthly horizon buckets keyed by (year, month) for dates strictly after `window_end`.
    let mut month_tasks: BTreeMap<(i32, u8), Vec<(CalendarDate, TaskViewItem)>> = BTreeMap::new();
    let mut month_projects: BTreeMap<(i32, u8), Vec<(CalendarDate, ProjectSummary)>> =
        BTreeMap::new();
    let mut month_deadlines: BTreeMap<(i32, u8), Vec<DeadlineCallout>> = BTreeMap::new();
    let mut month_forecasts: BTreeMap<(i32, u8), Vec<RepeatForecast>> = BTreeMap::new();

    let mut warnings = Vec::new();
    let mut plan_iter = user_plans_iter(state, user_id).peekable();

    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        if task.is_trashed()
            || task.is_logged()
            || !task.lifecycle.is_open()
            || is_in_archived_heading_from_set(task, &archived_headings)
        {
            continue;
        }

        let scheduled = upcoming_scheduled_date(task, plan, local_today);
        let parent_active = parent_active_from_map(task, &project_active);
        let deadline_callout_date = upcoming_deadline_callout_date_with_parent_active(
            task,
            plan,
            parent_active,
            local_today,
        );

        if scheduled.is_none() && deadline_callout_date.is_none() {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }

        if let Some(sched_date) = scheduled {
            let item = make_task_item(task, plan, false, local_today, &checklists);
            if let Some(warning) = &item.date_warning {
                warnings.push(warning.clone());
            }
            if let Some(&idx) = day_index.get(&sched_date) {
                day_buckets[idx].tasks.push(item);
            } else if window_end.is_some_and(|end| sched_date > end) {
                month_tasks
                    .entry((sched_date.year(), sched_date.month()))
                    .or_default()
                    .push((sched_date, item));
            }
        }

        if let Some(due_date) = deadline_callout_date {
            let callout = DeadlineCallout {
                target: DeadlineTarget::Task(task.id),
                title: task.title.clone(),
                deadline: due_date,
            };
            if let Some(&idx) = day_index.get(&due_date) {
                day_buckets[idx].deadline_callouts.push(callout);
            } else if window_end.is_some_and(|end| due_date > end) {
                month_deadlines
                    .entry((due_date.year(), due_date.month()))
                    .or_default()
                    .push(callout);
            }
        }
    }

    // Future-scheduled projects and project deadline callouts.
    for project in state.projects.values() {
        if project.trashed_at.is_some()
            || project.logged_at.is_some()
            || !project.lifecycle.is_open()
        {
            continue;
        }

        let sched_date = match project.planning {
            PlanningBucket::Scheduled(d) if d > local_today => Some(d),
            _ => None,
        };
        let due_date = if project.planning != PlanningBucket::Someday {
            project.deadline.filter(|&d| d > local_today)
        } else {
            None
        };

        if sched_date.is_none() && due_date.is_none() {
            continue;
        }
        if !tag_filter.matches_project(state, project) {
            continue;
        }

        if let Some(date) = sched_date {
            let summary = build_project_summary(project, &progress_map);
            if let Some(&idx) = day_index.get(&date) {
                day_buckets[idx].projects.push(summary);
            } else if window_end.is_some_and(|end| date > end) {
                month_projects
                    .entry((date.year(), date.month()))
                    .or_default()
                    .push((date, summary));
            }
        }

        if let Some(due) = due_date {
            let callout = DeadlineCallout {
                target: DeadlineTarget::Project(project.id),
                title: project.title.clone(),
                deadline: due,
            };
            if let Some(&idx) = day_index.get(&due) {
                day_buckets[idx].deadline_callouts.push(callout);
            } else if window_end.is_some_and(|end| due > end) {
                month_deadlines
                    .entry((due.year(), due.month()))
                    .or_default()
                    .push(callout);
            }
        }
    }

    // Repeating forecasts via `repeat::forecast_upcoming`.
    if let Some(from_date) = window_start {
        let forecast_days = query
            .upcoming_forecast_days
            .unwrap_or(DEFAULT_UPCOMING_FORECAST_DAYS)
            .max(UPCOMING_DAILY_WINDOW_DAYS as u16);
        let max_date = CalendarDate::new(9999, 12, 31).expect("9999-12-31 is valid");
        let until_date = local_today
            .add_days(i32::from(forecast_days))
            .unwrap_or(max_date);
        for template in state.repeat_templates.values() {
            if template.paused || template.stopped_at.is_some() {
                continue;
            }
            if !tag_filter.is_empty()
                && !template_parent_matches_tags(state, template.parent, tag_filter)
            {
                continue;
            }
            if let Ok(forecasts) = forecast_upcoming(template, from_date, until_date) {
                for forecast in forecasts {
                    if is_forecast_materialized(state, &forecast) {
                        continue;
                    }

                    if let Some(&idx) = day_index.get(&forecast.start_date) {
                        day_buckets[idx].repeat_forecasts.push(forecast);
                    } else if window_end.is_some_and(|end| forecast.start_date > end) {
                        month_forecasts
                            .entry((forecast.start_date.year(), forecast.start_date.month()))
                            .or_default()
                            .push(forecast);
                    }
                }
            }
        }
    }

    // Read-only calendar agenda slot in the 7-day window.
    for event in &query.calendar_agenda {
        if let Some(&idx) = day_index.get(&event.date) {
            day_buckets[idx].calendar_events.push(event.clone());
        }
    }

    // Finalize `is_clear` flags and deterministic ordering within each day bucket.
    for bucket in &mut day_buckets {
        bucket.tasks.sort_by_key(|t| t.task_id);
        bucket.projects.sort_by_key(|p| p.project_id);
        bucket
            .deadline_callouts
            .sort_by(|a, b| a.title.cmp(&b.title));
        bucket.repeat_forecasts.sort_by(|a, b| {
            a.start_date
                .cmp(&b.start_date)
                .then_with(|| a.template_id.cmp(&b.template_id))
        });
        bucket.calendar_events.sort_by(|a, b| {
            b.all_day
                .cmp(&a.all_day)
                .then_with(|| a.start_time.cmp(&b.start_time))
                .then_with(|| a.id.cmp(&b.id))
        });
        bucket.is_clear = bucket.tasks.is_empty()
            && bucket.projects.is_empty()
            && bucket.deadline_callouts.is_empty()
            && bucket.repeat_forecasts.is_empty()
            && bucket.calendar_events.is_empty();
    }

    // Collect union of populated month keys in chronological order.
    let mut month_keys: Vec<(i32, u8)> = month_tasks
        .keys()
        .chain(month_projects.keys())
        .chain(month_deadlines.keys())
        .chain(month_forecasts.keys())
        .copied()
        .collect();
    month_keys.sort_unstable();
    month_keys.dedup();

    let mut months = Vec::with_capacity(month_keys.len());
    for (year, month) in month_keys {
        let mut tasks_with_dates = month_tasks.remove(&(year, month)).unwrap_or_default();
        tasks_with_dates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.task_id.cmp(&b.1.task_id)));
        let tasks = tasks_with_dates.into_iter().map(|(_, t)| t).collect();

        let mut projs_with_dates = month_projects.remove(&(year, month)).unwrap_or_default();
        projs_with_dates.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.project_id.cmp(&b.1.project_id))
        });
        let projects = projs_with_dates.into_iter().map(|(_, p)| p).collect();

        let mut deadline_callouts = month_deadlines.remove(&(year, month)).unwrap_or_default();
        deadline_callouts.sort_by(|a, b| {
            a.deadline
                .cmp(&b.deadline)
                .then_with(|| a.title.cmp(&b.title))
        });

        let mut repeat_forecasts = month_forecasts.remove(&(year, month)).unwrap_or_default();
        repeat_forecasts.sort_by(|a, b| {
            a.start_date
                .cmp(&b.start_date)
                .then_with(|| a.template_id.cmp(&b.template_id))
        });

        months.push(UpcomingMonthBucket {
            year,
            month,
            tasks,
            projects,
            deadline_callouts,
            repeat_forecasts,
        });
    }

    UpcomingView {
        days: day_buckets,
        months,
        warnings,
    }
}

fn template_parent_matches_tags(
    state: &WorkspaceState,
    parent: Option<TaskParent>,
    tag_filter: &CompiledTagFilter,
) -> bool {
    // Check if ancestor container tags satisfy tag_filter.
    let synthetic_task = Task {
        id: TaskId::from_uuid(Uuid::nil()),
        title: String::new(),
        notes: String::new(),
        processing: ProcessingState::Processed,
        parent,
        deadline: None,
        effort_minutes: None,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: None,
        created_by: UserId::from_uuid(Uuid::nil()),
        updated_by: UserId::from_uuid(Uuid::nil()),
        completed_by: None,
        repeat_occurrence: None,
        source_url: None,
        tag_ids: Vec::new(),
        created_at: crate::model::Timestamp::from_millis(0),
        updated_at: crate::model::Timestamp::from_millis(0),
    };
    tag_filter.matches_task(state, &synthetic_task)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ParentGroupKey {
    Loose,
    Area(AreaId),
    Project(ProjectId),
}

fn parent_group_key(parent: Option<TaskParent>) -> ParentGroupKey {
    match parent {
        None => ParentGroupKey::Loose,
        Some(TaskParent::Area(area_id)) => ParentGroupKey::Area(area_id),
        Some(TaskParent::Project { project_id, .. }) => ParentGroupKey::Project(project_id),
    }
}

/// Groups `items` by direct parent in deterministic sidebar order:
/// 1. Loose tasks (if `include_loose_group == true`),
/// 2. Loose active projects (`area_id == None`),
/// 3. Areas (each area's direct tasks followed by its projects).
///
/// Empty groups are omitted.
fn group_items_by_sidebar_parent(
    state: &WorkspaceState,
    items: &[TaskViewItem],
    local_today: CalendarDate,
    include_loose_group: bool,
) -> Vec<TaskGroup> {
    let mut buckets: HashMap<ParentGroupKey, Vec<TaskViewItem>> = HashMap::new();
    for item in items {
        buckets
            .entry(parent_group_key(item.parent))
            .or_default()
            .push(item.clone());
    }

    assemble_sidebar_groups(state, buckets, local_today, include_loose_group)
}

fn assemble_sidebar_groups(
    state: &WorkspaceState,
    mut buckets: HashMap<ParentGroupKey, Vec<TaskViewItem>>,
    local_today: CalendarDate,
    include_loose_group: bool,
) -> Vec<TaskGroup> {
    let mut groups = Vec::new();

    if include_loose_group
        && let Some(loose) = buckets.remove(&ParentGroupKey::Loose)
        && !loose.is_empty()
    {
        groups.push(TaskGroup {
            header: GroupHeader::Loose,
            tasks: loose,
        });
    }

    // Partition projects by owning area for O(P) sidebar traversal.
    let mut loose_projects: Vec<&Project> = Vec::new();
    let mut projects_by_area: HashMap<AreaId, Vec<&Project>> = HashMap::new();
    for project in state.projects.values() {
        if let Some(area_id) = project.area_id {
            projects_by_area.entry(area_id).or_default().push(project);
        } else {
            loose_projects.push(project);
        }
    }

    loose_projects.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.id.cmp(&b.id))
    });

    for project in loose_projects {
        if let Some(tasks) = buckets.remove(&ParentGroupKey::Project(project.id))
            && !tasks.is_empty()
        {
            groups.push(TaskGroup {
                header: GroupHeader::Project {
                    project_id: project.id,
                    title: project.title.clone(),
                    area_id: None,
                },
                tasks,
            });
        }
    }

    let mut areas: Vec<_> = state.areas.values().collect();
    areas.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });

    for area in areas {
        if let Some(tasks) = buckets.remove(&ParentGroupKey::Area(area.id))
            && !tasks.is_empty()
        {
            groups.push(TaskGroup {
                header: GroupHeader::Area {
                    area_id: area.id,
                    name: area.name.clone(),
                },
                tasks,
            });
        }

        if let Some(mut area_projects) = projects_by_area.remove(&area.id) {
            let area_order = context_order_map(state, OrderContext::Area(area.id));
            area_projects.sort_by(|a, b| {
                let ka = area_order.get(&a.id.as_uuid()).copied();
                let kb = area_order.get(&b.id.as_uuid()).copied();
                match (ka, kb) {
                    (Some(x), Some(y)) => x.cmp(y),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
                .then_with(|| {
                    is_project_active(b, local_today).cmp(&is_project_active(a, local_today))
                })
                .then_with(|| a.created_at.cmp(&b.created_at))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.id.cmp(&b.id))
            });

            for project in area_projects {
                if let Some(tasks) = buckets.remove(&ParentGroupKey::Project(project.id))
                    && !tasks.is_empty()
                {
                    groups.push(TaskGroup {
                        header: GroupHeader::Project {
                            project_id: project.id,
                            title: project.title.clone(),
                            area_id: Some(area.id),
                        },
                        tasks,
                    });
                }
            }
        }
    }

    // Fallback for any orphaned parent keys (e.g., project referencing missing area).
    if !buckets.is_empty() {
        let mut leftover: Vec<_> = buckets.into_iter().collect();
        leftover.sort_by_key(|(k, _)| match k {
            ParentGroupKey::Loose => (0u8, Uuid::nil()),
            ParentGroupKey::Area(id) => (1u8, id.as_uuid()),
            ParentGroupKey::Project(id) => (2u8, id.as_uuid()),
        });
        for (key, tasks) in leftover {
            if tasks.is_empty() {
                continue;
            }
            let header = match key {
                ParentGroupKey::Loose => GroupHeader::Loose,
                ParentGroupKey::Area(area_id) => GroupHeader::Area {
                    area_id,
                    name: state
                        .areas
                        .get(&area_id)
                        .map_or_else(String::new, |a| a.name.clone()),
                },
                ParentGroupKey::Project(project_id) => GroupHeader::Project {
                    project_id,
                    title: state
                        .projects
                        .get(&project_id)
                        .map_or_else(String::new, |p| p.title.clone()),
                    area_id: state.projects.get(&project_id).and_then(|p| p.area_id),
                },
            };
            groups.push(TaskGroup { header, tasks });
        }
    }

    groups
}

fn build_anytime(
    state: &WorkspaceState,
    user_id: UserId,
    query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> AnytimeView {
    let project_active = build_project_active_map(state, local_today);
    let archived_headings = build_archived_heading_set(state);
    let checklists = build_checklist_counts(state);
    let mut plan_iter = user_plans_iter(state, user_id).peekable();

    let mut loose_rows: Vec<(i64, TaskViewItem)> = Vec::new();
    let mut grouped_buckets: HashMap<ParentGroupKey, Vec<(i64, TaskViewItem)>> = HashMap::new();

    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        if is_in_archived_heading_from_set(task, &archived_headings) {
            continue;
        }
        let parent_active = parent_active_from_map(task, &project_active);
        if !is_visible_in_anytime_with_parent_active(task, plan, parent_active, local_today) {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }

        let is_in_today = is_visible_in_today_with_parent_active(
            task,
            plan,
            parent_active,
            local_today,
            query.utc_offset_minutes,
        );
        let item = make_task_item(task, plan, is_in_today, local_today, &checklists);
        match parent_group_key(task.parent) {
            ParentGroupKey::Loose => loose_rows.push((task.created_at.as_millis(), item)),
            key => grouped_buckets
                .entry(key)
                .or_default()
                .push((task.created_at.as_millis(), item)),
        }
    }

    loose_rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.task_id.cmp(&b.1.task_id)));
    let loose_tasks: Vec<TaskViewItem> = loose_rows.into_iter().map(|(_, item)| item).collect();

    let mut sorted_buckets: HashMap<ParentGroupKey, Vec<TaskViewItem>> =
        HashMap::with_capacity(grouped_buckets.len());
    for (key, mut rows) in grouped_buckets {
        rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.task_id.cmp(&b.1.task_id)));
        sorted_buckets.insert(key, rows.into_iter().map(|(_, item)| item).collect());
    }

    let groups = assemble_sidebar_groups(state, sorted_buckets, local_today, false);

    let yellow_star_task_ids = loose_tasks
        .iter()
        .chain(groups.iter().flat_map(|g| g.tasks.iter()))
        .filter(|t| t.is_in_today)
        .map(|t| t.task_id)
        .collect();

    AnytimeView {
        loose_tasks,
        groups,
        yellow_star_task_ids,
    }
}

fn build_someday(
    state: &WorkspaceState,
    user_id: UserId,
    _query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> SomedayView {
    let checklists = build_checklist_counts(state);
    let progress_map = build_project_progress_map(state);
    let mut plan_iter = user_plans_iter(state, user_id).peekable();

    let mut tasks = Vec::new();
    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        if !is_visible_in_someday(state, task, plan) {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }
        tasks.push(make_task_item(task, plan, false, local_today, &checklists));
    }

    let mut projects = Vec::new();
    for project in state.projects.values() {
        if project.trashed_at.is_some()
            || project.logged_at.is_some()
            || !project.lifecycle.is_open()
            || project.planning != PlanningBucket::Someday
        {
            continue;
        }
        if !tag_filter.matches_project(state, project) {
            continue;
        }
        projects.push(build_project_summary(project, &progress_map));
    }

    SomedayView { tasks, projects }
}

fn build_logbook(
    state: &WorkspaceState,
    user_id: UserId,
    query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> LogbookView {
    let checklists = build_checklist_counts(state);
    let progress_map = build_project_progress_map(state);
    let mut plan_iter = user_plans_iter(state, user_id).peekable();

    let mut task_rows = Vec::new();
    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        let Some(logged_at) = task.logged_at else {
            continue;
        };
        if task.is_trashed() || !query.logbook_filter.matches(task.lifecycle) {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }
        task_rows.push((
            logged_at,
            make_task_item(task, plan, false, local_today, &checklists),
        ));
    }
    task_rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.task_id.cmp(&b.1.task_id)));

    let mut proj_rows = Vec::new();
    for project in state.projects.values() {
        let Some(logged_at) = project.logged_at else {
            continue;
        };
        if project.trashed_at.is_some() || !query.logbook_filter.matches(project.lifecycle) {
            continue;
        }
        if !tag_filter.matches_project(state, project) {
            continue;
        }
        proj_rows.push((logged_at, build_project_summary(project, &progress_map)));
    }
    proj_rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.project_id.cmp(&b.1.project_id))
    });

    LogbookView {
        filter: query.logbook_filter,
        tasks: task_rows.into_iter().map(|(_, t)| t).collect(),
        projects: proj_rows.into_iter().map(|(_, p)| p).collect(),
    }
}

fn build_trash(
    state: &WorkspaceState,
    user_id: UserId,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> TrashView {
    let checklists = build_checklist_counts(state);
    let progress_map = build_project_progress_map(state);
    let mut plan_iter = user_plans_iter(state, user_id).peekable();

    let mut task_rows = Vec::new();
    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        let Some(trashed_at) = task.trashed_at else {
            continue;
        };
        if !tag_filter.matches_task(state, task) {
            continue;
        }
        task_rows.push((
            trashed_at,
            make_task_item(task, plan, false, local_today, &checklists),
        ));
    }
    task_rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.task_id.cmp(&b.1.task_id)));

    let mut proj_rows = Vec::new();
    for project in state.projects.values() {
        let Some(trashed_at) = project.trashed_at else {
            continue;
        };
        if !tag_filter.matches_project(state, project) {
            continue;
        }
        proj_rows.push((trashed_at, build_project_summary(project, &progress_map)));
    }
    proj_rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.project_id.cmp(&b.1.project_id))
    });

    let mut heading_rows = Vec::new();
    for heading in state.headings.values() {
        let Some(trashed_at) = heading.trashed_at else {
            continue;
        };
        let project = state.projects.get(&heading.project_id);
        if !tag_filter.is_empty() && !project.is_some_and(|p| tag_filter.matches_project(state, p))
        {
            continue;
        }
        heading_rows.push((
            trashed_at,
            TrashedHeadingSummary {
                heading_id: heading.id,
                project_id: heading.project_id,
                project_title: project.map(|p| p.title.clone()),
                title: heading.title.clone(),
                archived_at: heading.archived_at,
                trashed_at,
            },
        ));
    }
    heading_rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.heading_id.cmp(&b.1.heading_id))
    });

    TrashView {
        tasks: task_rows.into_iter().map(|(_, t)| t).collect(),
        projects: proj_rows.into_iter().map(|(_, p)| p).collect(),
        headings: heading_rows.into_iter().map(|(_, h)| h).collect(),
    }
}

fn build_area(
    state: &WorkspaceState,
    user_id: UserId,
    area_id: AreaId,
    query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> AreaView {
    let Some(area) = state.areas.get(&area_id) else {
        return AreaView {
            area_id,
            name: String::new(),
            found: false,
            active_projects: Vec::new(),
            later_projects: Vec::new(),
            tasks: Vec::new(),
            later_tasks: Vec::new(),
        };
    };

    let progress_map = build_project_progress_map(state);
    let checklists = build_checklist_counts(state);
    let order_map = context_order_map(state, OrderContext::Area(area_id));

    let mut active_project_refs = Vec::new();
    let mut later_project_refs = Vec::new();
    for project in state.projects.values() {
        if project.area_id != Some(area_id)
            || project.trashed_at.is_some()
            || project.logged_at.is_some()
            || !project.lifecycle.is_open()
        {
            continue;
        }
        if !tag_filter.matches_project(state, project) {
            continue;
        }
        if is_project_active(project, local_today) {
            active_project_refs.push(project);
        } else {
            later_project_refs.push(project);
        }
    }

    let sort_area_projects = |projects: &mut Vec<&Project>| {
        projects.sort_by(|a, b| {
            let ka = order_map.get(&a.id.as_uuid()).copied();
            let kb = order_map.get(&b.id.as_uuid()).copied();
            match (ka, kb) {
                (Some(x), Some(y)) => x.cmp(y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| a.created_at.cmp(&b.created_at))
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.id.cmp(&b.id))
        });
    };
    sort_area_projects(&mut active_project_refs);
    sort_area_projects(&mut later_project_refs);

    let active_projects = active_project_refs
        .into_iter()
        .map(|p| build_project_summary(p, &progress_map))
        .collect();
    let later_projects = later_project_refs
        .into_iter()
        .map(|p| build_project_summary(p, &progress_map))
        .collect();

    let mut active_task_rows = Vec::new();
    let mut later_task_rows = Vec::new();
    let mut plan_iter = user_plans_iter(state, user_id).peekable();
    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        if task.parent != Some(TaskParent::Area(area_id)) || task.is_trashed() || task.is_logged() {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }

        let is_today = is_visible_in_today_with_parent_active(
            task,
            plan,
            true,
            local_today,
            query.utc_offset_minutes,
        );
        let item = make_task_item(task, plan, is_today, local_today, &checklists);
        let key = order_map.get(&task_id.as_uuid()).copied();
        let row = (key, task.created_at.as_millis(), item);

        match effective_planning(plan) {
            PlanningBucket::Someday => later_task_rows.push(row),
            PlanningBucket::Scheduled(d) if d > local_today => later_task_rows.push(row),
            _ => active_task_rows.push(row),
        }
    }

    sort_by_order_key(&mut active_task_rows);
    sort_by_order_key(&mut later_task_rows);

    AreaView {
        area_id,
        name: area.name.clone(),
        found: true,
        active_projects,
        later_projects,
        tasks: active_task_rows.into_iter().map(|(_, _, t)| t).collect(),
        later_tasks: later_task_rows.into_iter().map(|(_, _, t)| t).collect(),
    }
}

fn build_project(
    state: &WorkspaceState,
    user_id: UserId,
    project_id: ProjectId,
    query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> ProjectView {
    let Some(project) = state.projects.get(&project_id) else {
        return ProjectView {
            project_id,
            title: String::new(),
            notes: String::new(),
            found: false,
            planning: PlanningBucket::Active,
            deadline: None,
            lifecycle: LifecycleState::Open,
            unheaded_tasks: Vec::new(),
            headings: Vec::new(),
            archived_headings: Vec::new(),
            later_tasks: Vec::new(),
            progress: ProjectProgress::default(),
        };
    };

    let checklists = build_checklist_counts(state);
    let project_is_active = is_project_active(project, local_today);
    let project_order = context_order_map(state, OrderContext::Project(project_id));
    let archived_heading_set = build_archived_heading_set(state);

    // Partition headings belonging to this project into active vs. archived in manual order.
    let mut heading_list: Vec<&Heading> = Vec::new();
    let mut archived_heading_list: Vec<&Heading> = Vec::new();
    for heading in state
        .headings
        .values()
        .filter(|h| h.project_id == project_id && !h.is_trashed())
    {
        if heading.archived_at.is_some() {
            archived_heading_list.push(heading);
        } else {
            heading_list.push(heading);
        }
    }
    let sort_headings = |list: &mut Vec<&Heading>| {
        list.sort_by(|a, b| {
            let ka = project_order.get(&a.id.as_uuid()).copied();
            let kb = project_order.get(&b.id.as_uuid()).copied();
            match (ka, kb) {
                (Some(x), Some(y)) => x.cmp(y),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a
                    .created_at
                    .cmp(&b.created_at)
                    .then_with(|| a.id.cmp(&b.id)),
            }
        });
    };
    sort_headings(&mut heading_list);
    sort_headings(&mut archived_heading_list);

    let mut heading_tasks: HashMap<HeadingId, Vec<OrderedTaskRow<'_>>> =
        HashMap::with_capacity(heading_list.len());
    let mut heading_order_maps: HashMap<HeadingId, HashMap<Uuid, &OrderKey>> =
        HashMap::with_capacity(heading_list.len());
    for h in &heading_list {
        heading_tasks.insert(h.id, Vec::new());
        heading_order_maps.insert(h.id, context_order_map(state, OrderContext::Heading(h.id)));
    }

    let mut archived_heading_tasks: HashMap<HeadingId, Vec<OrderedTaskRow<'_>>> =
        HashMap::with_capacity(archived_heading_list.len());
    let mut archived_heading_order_maps: HashMap<HeadingId, HashMap<Uuid, &OrderKey>> =
        HashMap::with_capacity(archived_heading_list.len());
    for h in &archived_heading_list {
        archived_heading_tasks.insert(h.id, Vec::new());
        archived_heading_order_maps
            .insert(h.id, context_order_map(state, OrderContext::Heading(h.id)));
    }

    let mut unheaded_rows = Vec::new();
    let mut later_rows = Vec::new();
    let mut completed_count = 0u32;
    let mut open_count = 0u32;
    let mut canceled_count = 0u32;

    let mut plan_iter = user_plans_iter(state, user_id).peekable();
    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        let Some(TaskParent::Project {
            project_id: pid,
            heading_id,
        }) = task.parent
        else {
            continue;
        };
        if pid != project_id || task.is_trashed() {
            continue;
        }

        // Progress counts all non-trashed tasks in the project (even logged ones).
        match task.lifecycle {
            LifecycleState::Completed { .. } => completed_count += 1,
            LifecycleState::Open => open_count += 1,
            LifecycleState::Canceled { .. } => canceled_count += 1,
        }

        if task.is_logged() {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }

        // Keep all tasks (open, completed, canceled, active, or later) under an archived heading
        // tucked inside that archived heading — never spill into active/unheaded/later rows.
        if let Some(hid) = heading_id
            && let Some(bucket) = archived_heading_tasks.get_mut(&hid)
        {
            let item = make_task_item(task, plan, false, local_today, &checklists);
            let key = archived_heading_order_maps
                .get(&hid)
                .and_then(|m| m.get(&task_id.as_uuid()).copied());
            bucket.push((key, task.created_at.as_millis(), item));
            continue;
        }
        if is_in_archived_heading_from_set(task, &archived_heading_set) {
            continue;
        }

        let planning = effective_planning(plan);
        let is_today = is_visible_in_today_with_parent_active(
            task,
            plan,
            project_is_active,
            local_today,
            query.utc_offset_minutes,
        );
        let item = make_task_item(task, plan, is_today, local_today, &checklists);

        // Tasks are placed in the collapsible "Later" / inactive section when:
        // - The task itself is Someday or Scheduled > local_today, OR
        // - The parent project itself is Someday / future-start (unless explicitly scheduled <= today).
        let is_later = match planning {
            PlanningBucket::Someday => true,
            PlanningBucket::Scheduled(d) if d > local_today => true,
            PlanningBucket::Active if !project_is_active => true,
            _ => false,
        };

        if is_later {
            let key = project_order.get(&task_id.as_uuid()).copied();
            later_rows.push((key, task.created_at.as_millis(), item));
        } else if let Some(hid) = heading_id
            && let Some(bucket) = heading_tasks.get_mut(&hid)
        {
            let key = heading_order_maps
                .get(&hid)
                .and_then(|m| m.get(&task_id.as_uuid()).copied());
            bucket.push((key, task.created_at.as_millis(), item));
        } else {
            let key = project_order.get(&task_id.as_uuid()).copied();
            unheaded_rows.push((key, task.created_at.as_millis(), item));
        }
    }

    sort_by_order_key(&mut unheaded_rows);
    sort_by_order_key(&mut later_rows);

    let mut headings = Vec::with_capacity(heading_list.len());
    for h in heading_list {
        let mut rows = heading_tasks.remove(&h.id).unwrap_or_default();
        sort_by_order_key(&mut rows);
        headings.push(HeadingSection {
            heading_id: h.id,
            title: h.title.clone(),
            tasks: rows.into_iter().map(|(_, _, t)| t).collect(),
        });
    }

    let mut archived_headings = Vec::with_capacity(archived_heading_list.len());
    for h in archived_heading_list {
        let mut rows = archived_heading_tasks.remove(&h.id).unwrap_or_default();
        sort_by_order_key(&mut rows);
        if let Some(archived_at) = h.archived_at {
            archived_headings.push(ArchivedHeadingSection {
                heading_id: h.id,
                title: h.title.clone(),
                archived_at,
                tasks: rows.into_iter().map(|(_, _, t)| t).collect(),
            });
        }
    }

    ProjectView {
        project_id,
        title: project.title.clone(),
        notes: project.notes.clone(),
        found: true,
        planning: project.planning,
        deadline: project.deadline,
        lifecycle: project.lifecycle,
        unheaded_tasks: unheaded_rows.into_iter().map(|(_, _, t)| t).collect(),
        headings,
        archived_headings,
        later_tasks: later_rows.into_iter().map(|(_, _, t)| t).collect(),
        progress: ProjectProgress::from_counts(completed_count, open_count, canceled_count),
    }
}

fn build_tomorrow(
    state: &WorkspaceState,
    user_id: UserId,
    _query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> TomorrowView {
    let tomorrow = local_today.add_days(1).unwrap_or(local_today);
    let project_active = build_project_active_map(state, local_today);
    let archived_headings = build_archived_heading_set(state);
    let checklists = build_checklist_counts(state);
    let mut plan_iter = user_plans_iter(state, user_id).peekable();

    let mut tasks = Vec::new();
    let mut deadline_callouts = Vec::new();

    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        if task.is_trashed()
            || task.is_logged()
            || !task.lifecycle.is_open()
            || is_in_archived_heading_from_set(task, &archived_headings)
        {
            continue;
        }
        let is_scheduled_tomorrow = effective_planning(plan) == PlanningBucket::Scheduled(tomorrow);
        let parent_active = parent_active_from_map(task, &project_active);
        let is_due_tomorrow = task.deadline == Some(tomorrow)
            && effective_planning(plan) != PlanningBucket::Someday
            && parent_active;

        if !is_scheduled_tomorrow && !is_due_tomorrow {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }

        if is_scheduled_tomorrow {
            tasks.push(make_task_item(task, plan, false, local_today, &checklists));
        }
        if is_due_tomorrow {
            deadline_callouts.push(DeadlineCallout {
                target: DeadlineTarget::Task(task.id),
                title: task.title.clone(),
                deadline: tomorrow,
            });
        }
    }

    let mut repeat_forecasts = Vec::new();
    for template in state.repeat_templates.values() {
        if template.paused || template.stopped_at.is_some() {
            continue;
        }
        if !tag_filter.is_empty()
            && !template_parent_matches_tags(state, template.parent, tag_filter)
        {
            continue;
        }
        if let Ok(forecasts) = forecast_upcoming(template, tomorrow, tomorrow) {
            repeat_forecasts.extend(
                forecasts
                    .into_iter()
                    .filter(|forecast| !is_forecast_materialized(state, forecast)),
            );
        }
    }

    TomorrowView {
        date: tomorrow,
        tasks,
        deadline_callouts,
        repeat_forecasts,
    }
}

fn is_forecast_materialized(state: &WorkspaceState, forecast: &RepeatForecast) -> bool {
    match forecast.entity_id {
        crate::repeat::OccurrenceEntityId::Task(tid) => state.tasks.contains_key(&tid),
        crate::repeat::OccurrenceEntityId::Project(pid) => state.projects.contains_key(&pid),
    }
}

fn build_deadlines(
    state: &WorkspaceState,
    user_id: UserId,
    query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> DeadlinesView {
    let project_active = build_project_active_map(state, local_today);
    let archived_headings = build_archived_heading_set(state);
    let progress_map = build_project_progress_map(state);
    let checklists = build_checklist_counts(state);
    let mut plan_iter = user_plans_iter(state, user_id).peekable();

    let mut task_rows = Vec::new();
    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        let Some(deadline) = task.deadline else {
            continue;
        };
        if task.is_trashed()
            || task.is_logged()
            || !task.lifecycle.is_open()
            || is_in_archived_heading_from_set(task, &archived_headings)
        {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }
        let parent_active = parent_active_from_map(task, &project_active);
        let is_today = is_visible_in_today_with_parent_active(
            task,
            plan,
            parent_active,
            local_today,
            query.utc_offset_minutes,
        );
        task_rows.push((
            deadline,
            make_task_item(task, plan, is_today, local_today, &checklists),
        ));
    }
    task_rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.task_id.cmp(&b.1.task_id)));

    let mut proj_rows = Vec::new();
    for project in state.projects.values() {
        let Some(deadline) = project.deadline else {
            continue;
        };
        if project.trashed_at.is_some()
            || project.logged_at.is_some()
            || !project.lifecycle.is_open()
        {
            continue;
        }
        if !tag_filter.matches_project(state, project) {
            continue;
        }
        proj_rows.push((deadline, build_project_summary(project, &progress_map)));
    }
    proj_rows.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.project_id.cmp(&b.1.project_id))
    });

    DeadlinesView {
        tasks: task_rows.into_iter().map(|(_, t)| t).collect(),
        projects: proj_rows.into_iter().map(|(_, p)| p).collect(),
    }
}

fn build_repeating(
    state: &WorkspaceState,
    user_id: UserId,
    query: &ViewQuery,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> RepeatingView {
    let project_active = build_project_active_map(state, local_today);
    let archived_headings = build_archived_heading_set(state);
    let checklists = build_checklist_counts(state);
    let horizon_end = local_today.add_days(365).unwrap_or(local_today);

    let mut templates = Vec::with_capacity(state.repeat_templates.len());
    for template in state.repeat_templates.values() {
        if !tag_filter.is_empty()
            && !template_parent_matches_tags(state, template.parent, tag_filter)
        {
            continue;
        }
        let next_occurrence = if template.paused || template.stopped_at.is_some() {
            None
        } else {
            forecast_upcoming(template, local_today, horizon_end)
                .ok()
                .and_then(|v| v.first().map(|f| f.occurrence_date))
        };
        templates.push(RepeatTemplateSummary {
            template_id: template.id,
            title: template.title.clone(),
            target_kind: template.target_kind,
            paused: template.paused,
            stopped: template.stopped_at.is_some(),
            next_occurrence,
        });
    }
    templates.sort_by(|a, b| {
        a.title
            .cmp(&b.title)
            .then_with(|| a.template_id.cmp(&b.template_id))
    });

    let mut occurrences = Vec::new();
    let mut plan_iter = user_plans_iter(state, user_id).peekable();
    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        if task.repeat_occurrence.is_none()
            || task.is_trashed()
            || task.is_logged()
            || !task.lifecycle.is_open()
            || is_in_archived_heading_from_set(task, &archived_headings)
        {
            continue;
        }
        if !tag_filter.matches_task(state, task) {
            continue;
        }
        let parent_active = parent_active_from_map(task, &project_active);
        let is_today = is_visible_in_today_with_parent_active(
            task,
            plan,
            parent_active,
            local_today,
            query.utc_offset_minutes,
        );
        occurrences.push(make_task_item(
            task,
            plan,
            is_today,
            local_today,
            &checklists,
        ));
    }

    RepeatingView {
        templates,
        occurrences,
    }
}

fn build_all_projects(
    state: &WorkspaceState,
    tag_filter: &CompiledTagFilter,
    local_today: CalendarDate,
) -> AllProjectsView {
    let progress_map = build_project_progress_map(state);
    let mut active_projects = Vec::new();
    let mut someday_projects = Vec::new();
    let mut scheduled_projects = Vec::new();

    for project in state.projects.values() {
        if project.trashed_at.is_some()
            || project.logged_at.is_some()
            || !project.lifecycle.is_open()
        {
            continue;
        }
        if !tag_filter.matches_project(state, project) {
            continue;
        }
        let summary = build_project_summary(project, &progress_map);
        match project.planning {
            PlanningBucket::Active => active_projects.push(summary),
            PlanningBucket::Someday => someday_projects.push(summary),
            PlanningBucket::Scheduled(d) if d <= local_today => active_projects.push(summary),
            PlanningBucket::Scheduled(_) => scheduled_projects.push(summary),
        }
    }

    AllProjectsView {
        active_projects,
        someday_projects,
        scheduled_projects,
    }
}

fn build_logged_projects(
    state: &WorkspaceState,
    tag_filter: &CompiledTagFilter,
) -> LoggedProjectsView {
    let progress_map = build_project_progress_map(state);
    let mut rows = Vec::new();
    for project in state.projects.values() {
        let Some(logged_at) = project.logged_at else {
            continue;
        };
        if project.trashed_at.is_some() {
            continue;
        }
        if !tag_filter.matches_project(state, project) {
            continue;
        }
        rows.push((logged_at, build_project_summary(project, &progress_map)));
    }
    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.project_id.cmp(&b.1.project_id))
    });

    LoggedProjectsView {
        projects: rows.into_iter().map(|(_, p)| p).collect(),
    }
}

fn build_global_tag(
    state: &WorkspaceState,
    user_id: UserId,
    tag_id: TagId,
    query: &ViewQuery,
    local_today: CalendarDate,
) -> GlobalTagView {
    let all_tags: Vec<_> = state.tags.values().cloned().collect();
    let expanded_tag_ids = expand_tag_descendants(&all_tags, tag_id);
    let tag_name = state.tags.get(&tag_id).map(|t| t.name.clone());

    let mut combined_tags = Vec::with_capacity(1 + query.tag_filter.len());
    combined_tags.push(tag_id);
    combined_tags.extend(query.tag_filter.iter().copied());
    let compiled = CompiledTagFilter::new(state, &combined_tags);

    let archived_headings = build_archived_heading_set(state);
    let checklists = build_checklist_counts(state);
    let progress_map = build_project_progress_map(state);
    let mut plan_iter = user_plans_iter(state, user_id).peekable();

    let mut tasks = Vec::new();
    for (&task_id, task) in &state.tasks {
        let plan = advance_plan_cursor(&mut plan_iter, task_id);
        if task.is_trashed()
            || task.is_logged()
            || !task.lifecycle.is_open()
            || is_in_archived_heading_from_set(task, &archived_headings)
        {
            continue;
        }
        if !compiled.matches_task(state, task) {
            continue;
        }
        let parent_active = is_parent_project_active(state, task, local_today);
        let is_today = is_visible_in_today_with_parent_active(
            task,
            plan,
            parent_active,
            local_today,
            query.utc_offset_minutes,
        );
        tasks.push(make_task_item(
            task,
            plan,
            is_today,
            local_today,
            &checklists,
        ));
    }

    let mut projects = Vec::new();
    for project in state.projects.values() {
        if project.trashed_at.is_some()
            || project.logged_at.is_some()
            || !project.lifecycle.is_open()
        {
            continue;
        }
        if !compiled.matches_project(state, project) {
            continue;
        }
        projects.push(build_project_summary(project, &progress_map));
    }

    GlobalTagView {
        tag_id,
        tag_name,
        expanded_tag_ids,
        tasks,
        projects,
    }
}
