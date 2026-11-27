//! Deterministic repeating engine for OpenDing (`FixedSchedule` and `AfterCompletion`).
//!
//! Provides pure-Rust cadence date stepping, deterministic UUIDv5 occurrence IDs,
//! idempotent catch-up materialization bounded by [`DEFAULT_CATCHUP_CAP`],
//! lifecycle helpers (`CreateNextCopy`, `Pause`, `Resume`, `Stop`), Upcoming
//! dashed forecast previews, and domain constraint validators.

use std::collections::{HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::action::{DomainAction, FieldPatch};
use crate::calendar::{
    CalendarDate, LocalWallTime, OPENDING_OCCURRENCE_NAMESPACE, Weekday, days_in_month,
    deterministic_occurrence_uuid, last_weekday_of_month, nth_weekday_of_month,
};
use crate::error::DomainError;
use crate::model::{
    LifecycleState, MonthlyDayRule, OccurrenceMeta, PlanningBucket, ProcessingState, Project,
    ProjectId, RepeatCadence, RepeatMode, RepeatTargetKind, RepeatTemplate, RepeatTemplateId, Task,
    TaskId, TaskParent, Timestamp, UserId, UserTaskPlan,
};
use crate::wire::{ExpectedOccurrence, RecurrenceExpected, RecurrenceInput};

/// Default upper bound on missed `FixedSchedule` occurrences materialized in a
/// single catch-up pass so long offline hibernation never explodes stale copies.
pub const DEFAULT_CATCHUP_CAP: u16 = 30;

/// Maximum number of forecast entries returned by [`forecast_upcoming`] as a
/// safety guard against unbounded date windows.
const MAX_FORECAST_ENTRIES: usize = 10_000;

/// Deterministic entity identifier for a materialized repeat occurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OccurrenceEntityId {
    /// Deterministic UUIDv5 identifier for a recurring [`Task`].
    Task(TaskId),
    /// Deterministic UUIDv5 identifier for a recurring [`crate::model::Project`].
    Project(ProjectId),
}

impl OccurrenceEntityId {
    /// Returns the inner [`TaskId`] if this is a task occurrence.
    #[must_use]
    pub const fn task_id(self) -> Option<TaskId> {
        match self {
            Self::Task(id) => Some(id),
            Self::Project(_) => None,
        }
    }

    /// Returns the inner [`ProjectId`] if this is a project occurrence.
    #[must_use]
    pub const fn project_id(self) -> Option<ProjectId> {
        match self {
            Self::Task(_) => None,
            Self::Project(id) => Some(id),
        }
    }

    /// Returns the raw underlying [`Uuid`].
    #[must_use]
    pub const fn as_uuid(self) -> Uuid {
        match self {
            Self::Task(id) => id.as_uuid(),
            Self::Project(id) => id.as_uuid(),
        }
    }
}

/// Generates the deterministic UUIDv5 [`TaskId`] for a repeat occurrence.
///
/// Delegates to [`deterministic_occurrence_uuid`] using
/// [`OPENDING_OCCURRENCE_NAMESPACE`] and `"{template_id}:{occurrence_date}"`.
#[must_use]
pub fn occurrence_id(template_id: RepeatTemplateId, occurrence_date: CalendarDate) -> TaskId {
    deterministic_occurrence_uuid(template_id, occurrence_date)
}

/// Generates the deterministic UUIDv5 [`ProjectId`] for a recurring project occurrence.
///
/// Uses [`OPENDING_OCCURRENCE_NAMESPACE`] with a domain-separated key
/// `"project:{template_id}:{occurrence_date}"` so task and project occurrence IDs
/// can never collide.
#[must_use]
pub fn project_occurrence_id(
    template_id: RepeatTemplateId,
    occurrence_date: CalendarDate,
) -> ProjectId {
    let name = format!("project:{template_id}:{occurrence_date}");
    ProjectId::from_uuid(Uuid::new_v5(
        &OPENDING_OCCURRENCE_NAMESPACE,
        name.as_bytes(),
    ))
}

/// Computes the deterministic [`OccurrenceEntityId`] for `template_id`,
/// `target_kind`, and `occurrence_date`.
#[must_use]
pub fn occurrence_entity_id(
    template_id: RepeatTemplateId,
    target_kind: RepeatTargetKind,
    occurrence_date: CalendarDate,
) -> OccurrenceEntityId {
    match target_kind {
        RepeatTargetKind::Task => {
            OccurrenceEntityId::Task(occurrence_id(template_id, occurrence_date))
        }
        RepeatTargetKind::Project => {
            OccurrenceEntityId::Project(project_occurrence_id(template_id, occurrence_date))
        }
    }
}

/// Converts a slice of [`Weekday`] values into a normalized 7-bit bitmask
/// (`bit 0 = Mon`, ..., `bit 6 = Sun`).
#[must_use]
pub fn weekday_bitmask(weekdays: &[Weekday]) -> u8 {
    let mut mask = 0u8;
    for weekday in weekdays {
        mask |= 1u8 << weekday.index_from_monday();
    }
    mask
}

/// Validates a [`MonthlyDayRule`] for domain invariants.
pub fn validate_monthly_day_rule(day_rule: MonthlyDayRule) -> Result<(), DomainError> {
    match day_rule {
        MonthlyDayRule::DayOfMonth { day } => {
            if !(1..=31).contains(&day) {
                return Err(DomainError::InvalidInput(format!(
                    "repeat day_of_month must be in 1..=31, got {day}"
                )));
            }
            Ok(())
        }
        MonthlyDayRule::NthWeekday { nth, .. } => {
            if !(1..=5).contains(&nth) {
                return Err(DomainError::InvalidInput(format!(
                    "repeat nth_weekday must be in 1..=5, got {nth}"
                )));
            }
            Ok(())
        }
        MonthlyDayRule::LastWeekday { .. } => Ok(()),
    }
}

/// Validates a [`RepeatCadence`] for positive intervals, non-empty weekday sets,
/// and valid month/day rules.
pub fn validate_cadence(cadence: &RepeatCadence) -> Result<(), DomainError> {
    match cadence {
        RepeatCadence::Daily { interval } => {
            if *interval == 0 {
                return Err(DomainError::InvalidInput(
                    "repeat interval must be at least 1".to_string(),
                ));
            }
            Ok(())
        }
        RepeatCadence::Weekly { interval, weekdays } => {
            if *interval == 0 {
                return Err(DomainError::InvalidInput(
                    "repeat interval must be at least 1".to_string(),
                ));
            }
            if weekday_bitmask(weekdays) == 0 {
                return Err(DomainError::InvalidInput(
                    "weekly repeat cadence requires at least one weekday".to_string(),
                ));
            }
            Ok(())
        }
        RepeatCadence::Monthly { interval, day_rule } => {
            if *interval == 0 {
                return Err(DomainError::InvalidInput(
                    "repeat interval must be at least 1".to_string(),
                ));
            }
            validate_monthly_day_rule(*day_rule)
        }
        RepeatCadence::Yearly {
            interval,
            month,
            day_rule,
        } => {
            if *interval == 0 {
                return Err(DomainError::InvalidInput(
                    "repeat interval must be at least 1".to_string(),
                ));
            }
            if !(1..=12).contains(month) {
                return Err(DomainError::InvalidInput(format!(
                    "yearly repeat month must be in 1..=12, got {month}"
                )));
            }
            validate_monthly_day_rule(*day_rule)
        }
    }
}

/// Computes the optional deadline for an occurrence start date given
/// `deadline_offset_days` (`occurrence_date + deadline_offset_days`).
///
/// Matches the normative contract in [`RepeatTemplate::deadline_offset_days`] and
/// `contracts/vectors/03-recurrence.json`: `start_date` is `deadline_offset_days`
/// earlier than `deadline`.
pub fn compute_deadline(
    occurrence_date: CalendarDate,
    deadline_offset_days: Option<u16>,
) -> Result<Option<CalendarDate>, DomainError> {
    deadline_offset_days
        .map(|days| occurrence_date.add_days(i32::from(days)))
        .transpose()
}

/// Computes the occurrence start date appearing `deadline_offset_days` before a
/// target deadline date (`deadline - deadline_offset_days`).
pub fn start_date_for_deadline(
    deadline: CalendarDate,
    deadline_offset_days: u16,
) -> Result<CalendarDate, DomainError> {
    deadline.add_days(-i32::from(deadline_offset_days))
}

/// Resolves the first occurrence date on or after `anchor_date` satisfying `cadence`.
///
/// Returns `Ok(None)` only if no matching date exists within `0000-01-01..=9999-12-31`
/// (for example, an `NthWeekday` rule whose next match would exceed year 9999).
pub fn first_occurrence_on_or_after(
    cadence: &RepeatCadence,
    anchor_date: CalendarDate,
) -> Result<Option<CalendarDate>, DomainError> {
    validate_cadence(cadence)?;

    match cadence {
        RepeatCadence::Daily { .. } => Ok(Some(anchor_date)),
        RepeatCadence::Weekly { weekdays, .. } => {
            let mask = weekday_bitmask(weekdays);
            let anchor_idx = anchor_date.weekday().index_from_monday();

            if let Some(next_idx) = next_set_bit_from(mask, anchor_idx) {
                let delta = i32::from(next_idx - anchor_idx);
                return Ok(anchor_date.add_days(delta).ok());
            }

            let earliest_idx =
                next_set_bit_from(mask, 0).expect("validated non-empty weekday mask");
            let delta = i32::from(7 - anchor_idx + earliest_idx);
            Ok(anchor_date.add_days(delta).ok())
        }
        RepeatCadence::Monthly { day_rule, .. } => {
            let mut year = anchor_date.year();
            let mut month = anchor_date.month();
            loop {
                if let Some(candidate) = resolve_monthly_rule(year, month, *day_rule)
                    && candidate >= anchor_date
                {
                    return Ok(Some(candidate));
                }
                let Some((next_year, next_month)) = add_months_ym(year, month, 1) else {
                    return Ok(None);
                };
                year = next_year;
                month = next_month;
            }
        }
        RepeatCadence::Yearly {
            month, day_rule, ..
        } => {
            let mut year = anchor_date.year();
            loop {
                if let Some(candidate) = resolve_monthly_rule(year, *month, *day_rule)
                    && candidate >= anchor_date
                {
                    return Ok(Some(candidate));
                }
                if year >= 9999 {
                    return Ok(None);
                }
                year += 1;
            }
        }
    }
}

/// Computes the next occurrence date strictly after `previous_date` for `cadence`.
///
/// Guarantees strict forward progress (`returned > previous_date`) for every
/// valid cadence. Returns `Ok(None)` if the next date would exceed `9999-12-31`.
pub fn next_occurrence_after(
    cadence: &RepeatCadence,
    previous_date: CalendarDate,
) -> Result<Option<CalendarDate>, DomainError> {
    validate_cadence(cadence)?;

    match cadence {
        RepeatCadence::Daily { interval } => Ok(previous_date.add_days(i32::from(*interval)).ok()),
        RepeatCadence::Weekly { interval, weekdays } => {
            let mask = weekday_bitmask(weekdays);
            let prev_idx = previous_date.weekday().index_from_monday();

            if prev_idx < 6
                && let Some(next_idx) = next_set_bit_from(mask, prev_idx + 1)
            {
                let delta = i32::from(next_idx - prev_idx);
                return Ok(previous_date.add_days(delta).ok());
            }

            let earliest_idx =
                next_set_bit_from(mask, 0).expect("validated non-empty weekday mask");
            let delta = i32::from(*interval) * 7 - i32::from(prev_idx) + i32::from(earliest_idx);
            Ok(previous_date.add_days(delta).ok())
        }
        RepeatCadence::Monthly { interval, day_rule } => {
            let mut year = previous_date.year();
            let mut month = previous_date.month();
            let step = i64::from(*interval);

            loop {
                let Some((next_year, next_month)) = add_months_ym(year, month, step) else {
                    return Ok(None);
                };
                year = next_year;
                month = next_month;
                if let Some(candidate) = resolve_monthly_rule(year, month, *day_rule) {
                    return Ok(Some(candidate));
                }
            }
        }
        RepeatCadence::Yearly {
            interval,
            month,
            day_rule,
        } => {
            let mut year = i64::from(previous_date.year());
            let step = i64::from(*interval);

            loop {
                year += step;
                if year > 9999 {
                    return Ok(None);
                }
                if let Some(candidate) = resolve_monthly_rule(year as i32, *month, *day_rule) {
                    return Ok(Some(candidate));
                }
            }
        }
    }
}

/// Deterministic descriptor for a repeat occurrence ready to be materialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OccurrenceSpawn {
    /// Source repeat template identifier.
    pub template_id: RepeatTemplateId,
    /// Target entity kind (`Task` or `Project`).
    pub target_kind: RepeatTargetKind,
    /// Deterministic UUIDv5 identifier for the spawned entity.
    pub entity_id: OccurrenceEntityId,
    /// Canonical occurrence date key.
    pub occurrence_date: CalendarDate,
    /// Scheduled start date assigned to the materialized entity.
    pub start_date: CalendarDate,
    /// Optional computed deadline (`occurrence_date + deadline_offset_days`).
    pub deadline: Option<CalendarDate>,
    /// Local date on which the occurrence first enters Today.
    pub visible_in_today_on: CalendarDate,
    /// Prototype title copied from the template.
    pub title: String,
    /// Prototype Markdown notes copied from the template.
    pub notes: String,
    /// Optional structural parent copied from the template.
    pub parent: Option<TaskParent>,
    /// Optional local wall-clock reminder time copied from the template.
    pub reminder_time: Option<LocalWallTime>,
}

impl OccurrenceSpawn {
    /// Returns the deterministic [`TaskId`] if this descriptor targets a task.
    #[must_use]
    pub const fn task_id(&self) -> Option<TaskId> {
        self.entity_id.task_id()
    }

    /// Returns the deterministic [`ProjectId`] if this descriptor targets a project.
    #[must_use]
    pub const fn project_id(&self) -> Option<ProjectId> {
        self.entity_id.project_id()
    }

    /// Returns the [`OccurrenceMeta`] provenance record linking this occurrence
    /// to its parent [`RepeatTemplate`].
    #[must_use]
    pub const fn occurrence_meta(&self) -> OccurrenceMeta {
        OccurrenceMeta {
            template_id: self.template_id,
            occurrence_date: self.occurrence_date,
        }
    }

    /// Materializes a full [`Task`] entity from this descriptor.
    ///
    /// Fails with [`DomainError::InvalidTransition`] if `target_kind` is not
    /// [`RepeatTargetKind::Task`].
    pub fn to_task(&self, created_by: UserId, now: Timestamp) -> Result<Task, DomainError> {
        let Some(task_id) = self.task_id() else {
            return Err(DomainError::InvalidTransition(
                "cannot materialize a Task from a Project repeat occurrence".to_string(),
            ));
        };

        Ok(Task {
            id: task_id,
            title: self.title.clone(),
            notes: self.notes.clone(),
            processing: ProcessingState::Processed,
            parent: self.parent,
            deadline: self.deadline,
            effort_minutes: None,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: None,
            created_by,
            updated_by: created_by,
            completed_by: None,
            repeat_occurrence: Some(self.occurrence_meta()),
            source_url: None,
            tag_ids: Vec::new(),
            created_at: now,
            updated_at: now,
        })
    }

    /// Materializes a full [`Project`] entity from this descriptor.
    ///
    /// Fails with [`DomainError::InvalidTransition`] if `target_kind` is not
    /// [`RepeatTargetKind::Project`].
    pub fn to_project(&self, created_by: UserId, now: Timestamp) -> Result<Project, DomainError> {
        let Some(project_id) = self.project_id() else {
            return Err(DomainError::InvalidTransition(
                "cannot materialize a Project from a Task repeat occurrence".to_string(),
            ));
        };
        let area_id = match self.parent {
            Some(TaskParent::Area(id)) => Some(id),
            _ => None,
        };

        Ok(Project {
            id: project_id,
            title: self.title.clone(),
            notes: self.notes.clone(),
            area_id,
            planning: PlanningBucket::Scheduled(self.start_date),
            deadline: self.deadline,
            evening_intent: false,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            tag_ids: Vec::new(),
            created_by,
            updated_by: created_by,
            created_at: now,
            updated_at: now,
        })
    }

    /// Builds the initial [`UserTaskPlan`] scheduling this occurrence into Today
    /// on `self.start_date`.
    pub fn to_user_task_plan(
        &self,
        user_id: UserId,
        now: Timestamp,
    ) -> Result<UserTaskPlan, DomainError> {
        let Some(task_id) = self.task_id() else {
            return Err(DomainError::InvalidTransition(
                "cannot build a UserTaskPlan for a Project repeat occurrence".to_string(),
            ));
        };

        Ok(UserTaskPlan {
            user_id,
            task_id,
            planning: PlanningBucket::Scheduled(self.start_date),
            evening_intent: false,
            today_order: None,
            updated_at: now,
        })
    }

    /// Translates this spawn descriptor into deterministic [`DomainAction`] commands.
    #[must_use]
    pub fn to_domain_actions(&self, owner_user_id: UserId) -> Vec<DomainAction> {
        match self.entity_id {
            OccurrenceEntityId::Task(task_id) => vec![
                DomainAction::CreateTask {
                    task_id,
                    title: self.title.clone(),
                    notes: self.notes.clone(),
                    processing: ProcessingState::Processed,
                    parent: self.parent,
                    deadline: self.deadline,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                DomainAction::AssignPersonalPlan {
                    user_id: owner_user_id,
                    task_id,
                    planning: PlanningBucket::Scheduled(self.start_date),
                    evening_intent: false,
                    today_order: FieldPatch::Unchanged,
                },
            ],
            OccurrenceEntityId::Project(project_id) => {
                let area_id = match self.parent {
                    Some(TaskParent::Area(id)) => Some(id),
                    _ => None,
                };
                vec![DomainAction::CreateProject {
                    project_id,
                    title: self.title.clone(),
                    notes: self.notes.clone(),
                    area_id,
                    planning: PlanningBucket::Scheduled(self.start_date),
                    deadline: self.deadline,
                    tag_ids: Vec::new(),
                }]
            }
        }
    }

    /// Converts a task spawn descriptor into a conformance [`ExpectedOccurrence`].
    pub fn to_expected_occurrence(&self) -> Result<ExpectedOccurrence, DomainError> {
        let Some(task_id) = self.task_id() else {
            return Err(DomainError::InvalidTransition(
                "ExpectedOccurrence requires RepeatTargetKind::Task".to_string(),
            ));
        };
        Ok(ExpectedOccurrence {
            task_id,
            occurrence_date: self.occurrence_date,
            start_date: self.start_date,
            deadline: self.deadline,
            visible_in_today_on: self.visible_in_today_on,
        })
    }
}

/// Result of advancing a single `FixedSchedule` template through `local_today`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateAdvance {
    /// New occurrences that did not already exist in `existing_tasks`.
    pub spawns: Vec<OccurrenceSpawn>,
    /// Number of older due occurrences trimmed by `catchup_cap`.
    pub skipped_by_catchup_cap: usize,
    /// `true` when the template has an `end_date` and no further occurrences can
    /// be generated after `end_date`.
    pub stopped_after_end_date: bool,
}

/// Aggregated output of [`advance_fixed_repeats`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdvanceResult {
    /// Deterministic, idempotent spawn descriptors across all eligible templates.
    pub spawns: Vec<OccurrenceSpawn>,
    /// Total older due occurrences trimmed across templates by `catchup_cap`.
    pub skipped_by_catchup_cap: usize,
    /// Templates that reached and exhausted their inclusive `end_date`.
    pub exhausted_template_ids: Vec<RepeatTemplateId>,
}

impl AdvanceResult {
    /// Expands all spawn descriptors into [`DomainAction`] commands owned by each
    /// template's `created_by` user (or `fallback_owner` if not present in `templates`).
    #[must_use]
    pub fn to_domain_actions(
        &self,
        templates: &[RepeatTemplate],
        fallback_owner: UserId,
    ) -> Vec<DomainAction> {
        let mut actions = Vec::new();
        for spawn in &self.spawns {
            let owner = templates
                .iter()
                .find(|t| t.id == spawn.template_id)
                .map_or(fallback_owner, |t| t.created_by);
            actions.extend(spawn.to_domain_actions(owner));
        }
        actions
    }
}

/// Explicit `(template, anchor_date)` pair for [`advance_fixed_repeats_with_anchors`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnchoredTemplate<'a> {
    /// Repeat template to evaluate.
    pub template: &'a RepeatTemplate,
    /// First occurrence anchor date.
    pub anchor_date: CalendarDate,
}

/// Non-materialized preview entry for the Upcoming view's dashed repeat forecast.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepeatForecast {
    /// Source repeat template identifier.
    pub template_id: RepeatTemplateId,
    /// Target entity kind (`Task` or `Project`).
    pub target_kind: RepeatTargetKind,
    /// Deterministic UUIDv5 that this occurrence will receive if materialized.
    pub entity_id: OccurrenceEntityId,
    /// Forecasted occurrence date.
    pub occurrence_date: CalendarDate,
    /// Forecasted start date.
    pub start_date: CalendarDate,
    /// Optional forecasted deadline (`occurrence_date + deadline_offset_days`).
    pub deadline: Option<CalendarDate>,
    /// Prototype title copied from the template.
    pub title: String,
    /// Optional local wall-clock reminder time copied from the template.
    pub reminder_time: Option<LocalWallTime>,
}

/// Lifecycle transition result for [`pause_template`], [`resume_template`], and
/// [`stop_template`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateLifecycleUpdate {
    /// Updated template state.
    pub template: RepeatTemplate,
    /// Corresponding op-log [`DomainAction`].
    pub action: DomainAction,
}

/// Spawns the initial occurrence for either a `FixedSchedule` or `AfterCompletion`
/// template anchored on `anchor_date`.
///
/// Returns `Ok(None)` when the template is paused, permanently stopped, or the
/// first cadence date falls past `end_date`.
pub fn spawn_initial_occurrence(
    template: &RepeatTemplate,
    anchor_date: CalendarDate,
) -> Result<Option<OccurrenceSpawn>, DomainError> {
    validate_cadence(&template.cadence)?;
    if template.paused || template.stopped_at.is_some() {
        return Ok(None);
    }

    let Some(first_date) = first_occurrence_on_or_after(&template.cadence, anchor_date)? else {
        return Ok(None);
    };
    if template.end_date.is_some_and(|end| first_date > end) {
        return Ok(None);
    }

    Ok(Some(build_spawn(template, first_date)?))
}

/// Advances a single `FixedSchedule` template from `anchor_date` through
/// `local_today`, skipping any occurrence whose deterministic ID already exists
/// in `existing_ids` and capping missed copies to the most recent `catchup_cap`
/// due occurrences.
///
/// Keeping the most recent `catchup_cap` occurrences ensures both:
/// 1. Long offline hibernation never explodes thousands of stale historical copies.
/// 2. Repeated runs on the same `local_today` are strictly idempotent (0 new spawns).
pub fn advance_fixed_template(
    template: &RepeatTemplate,
    anchor_date: CalendarDate,
    existing_ids: &HashSet<Uuid>,
    local_today: CalendarDate,
    catchup_cap: u16,
) -> Result<TemplateAdvance, DomainError> {
    validate_cadence(&template.cadence)?;

    if template.mode != RepeatMode::FixedSchedule
        || template.paused
        || template.stopped_at.is_some()
    {
        return Ok(TemplateAdvance {
            spawns: Vec::new(),
            skipped_by_catchup_cap: 0,
            stopped_after_end_date: false,
        });
    }

    let effective_until = match template.end_date {
        Some(end) => local_today.min(end),
        None => local_today,
    };

    let Some(first_date) = first_occurrence_on_or_after(&template.cadence, anchor_date)? else {
        return Ok(TemplateAdvance {
            spawns: Vec::new(),
            skipped_by_catchup_cap: 0,
            stopped_after_end_date: false,
        });
    };

    if first_date > effective_until {
        let stopped_after_end_date = template.end_date.is_some_and(|end| first_date > end);
        return Ok(TemplateAdvance {
            spawns: Vec::new(),
            skipped_by_catchup_cap: 0,
            stopped_after_end_date,
        });
    }

    let (due_dates, skipped_by_catchup_cap, last_due_date) =
        collect_capped_due_dates(&template.cadence, first_date, effective_until, catchup_cap)?;

    let stopped_after_end_date = match template.end_date {
        Some(end) => match next_occurrence_after(&template.cadence, last_due_date)? {
            Some(next_after_last) => next_after_last > end,
            None => true,
        },
        None => false,
    };

    let mut spawns = Vec::with_capacity(due_dates.len());
    for occ_date in due_dates {
        let entity_id = occurrence_entity_id(template.id, template.target_kind, occ_date);
        if existing_ids.contains(&entity_id.as_uuid()) {
            continue;
        }
        spawns.push(build_spawn(template, occ_date)?);
    }

    Ok(TemplateAdvance {
        spawns,
        skipped_by_catchup_cap,
        stopped_after_end_date,
    })
}

/// Advances all active `FixedSchedule` templates through `local_today`, using
/// existing materialized task and project occurrences to deduplicate and anchor
/// each template (or `local_today` when a template has no existing occurrences yet).
///
/// Pass [`DEFAULT_CATCHUP_CAP`] (`30`) as `catchup_cap` for standard offline
/// catch-up protection.
pub fn advance_fixed_repeats(
    templates: &[RepeatTemplate],
    existing_tasks: &[Task],
    existing_projects: &[Project],
    local_today: CalendarDate,
    catchup_cap: u16,
) -> Result<AdvanceResult, DomainError> {
    let existing_ids = collect_existing_ids(existing_tasks, existing_projects);
    let mut spawns = Vec::new();
    let mut skipped_by_catchup_cap = 0usize;
    let mut exhausted_template_ids = Vec::new();

    for template in templates {
        if template.mode != RepeatMode::FixedSchedule {
            continue;
        }
        if template.paused || template.stopped_at.is_some() {
            continue;
        }

        let anchor_date = latest_occurrence_date(template, existing_tasks, existing_projects)
            .unwrap_or(local_today);
        let result = advance_fixed_template(
            template,
            anchor_date,
            &existing_ids,
            local_today,
            catchup_cap,
        )?;
        skipped_by_catchup_cap += result.skipped_by_catchup_cap;
        if result.stopped_after_end_date {
            exhausted_template_ids.push(template.id);
        }
        spawns.extend(result.spawns);
    }

    Ok(AdvanceResult {
        spawns,
        skipped_by_catchup_cap,
        exhausted_template_ids,
    })
}

/// Advances all active `FixedSchedule` templates using explicit per-template
/// anchor dates, skipping any occurrence whose deterministic ID already exists
/// in `existing_tasks` or `existing_projects`.
pub fn advance_fixed_repeats_with_anchors(
    templates: &[AnchoredTemplate<'_>],
    existing_tasks: &[Task],
    existing_projects: &[Project],
    local_today: CalendarDate,
    catchup_cap: u16,
) -> Result<AdvanceResult, DomainError> {
    let existing_ids = collect_existing_ids(existing_tasks, existing_projects);
    let mut spawns = Vec::new();
    let mut skipped_by_catchup_cap = 0usize;
    let mut exhausted_template_ids = Vec::new();

    for spec in templates {
        if spec.template.mode != RepeatMode::FixedSchedule {
            continue;
        }
        if spec.template.paused || spec.template.stopped_at.is_some() {
            continue;
        }

        let result = advance_fixed_template(
            spec.template,
            spec.anchor_date,
            &existing_ids,
            local_today,
            catchup_cap,
        )?;
        skipped_by_catchup_cap += result.skipped_by_catchup_cap;
        if result.stopped_after_end_date {
            exhausted_template_ids.push(spec.template.id);
        }
        spawns.extend(result.spawns);
    }

    Ok(AdvanceResult {
        spawns,
        skipped_by_catchup_cap,
        exhausted_template_ids,
    })
}

/// Spawns the next occurrence for an [`RepeatMode::AfterCompletion`] template
/// shifted relative to `completed_on`.
///
/// Late completion shifts the next occurrence forward from `completed_on`.
/// Returns `Ok(None)` when the template is paused, permanently stopped, or the
/// next occurrence would fall after `end_date`.
pub fn spawn_after_completion(
    template: &RepeatTemplate,
    completed_on: CalendarDate,
) -> Result<Option<OccurrenceSpawn>, DomainError> {
    if template.mode != RepeatMode::AfterCompletion {
        return Err(DomainError::InvalidTransition(
            "spawn_after_completion requires RepeatMode::AfterCompletion".to_string(),
        ));
    }
    validate_cadence(&template.cadence)?;

    if template.paused || template.stopped_at.is_some() {
        return Ok(None);
    }

    let Some(next_date) = next_occurrence_after(&template.cadence, completed_on)? else {
        return Ok(None);
    };
    if template.end_date.is_some_and(|end| next_date > end) {
        return Ok(None);
    }

    Ok(Some(build_spawn(template, next_date)?))
}

/// Idempotent variant of [`spawn_after_completion`] that skips spawning if the
/// deterministic occurrence ID already exists in `existing_tasks` or
/// `existing_projects`.
pub fn spawn_after_completion_idempotent(
    template: &RepeatTemplate,
    completed_on: CalendarDate,
    existing_tasks: &[Task],
    existing_projects: &[Project],
) -> Result<Option<OccurrenceSpawn>, DomainError> {
    let Some(spawn) = spawn_after_completion(template, completed_on)? else {
        return Ok(None);
    };
    let target_uuid = spawn.entity_id.as_uuid();
    if entity_id_exists(target_uuid, existing_tasks, existing_projects) {
        return Ok(None);
    }
    Ok(Some(spawn))
}

/// Evaluates whether a lifecycle transition on a materialized occurrence should
/// automatically spawn the next occurrence.
///
/// - Completing an [`RepeatMode::AfterCompletion`] occurrence spawns the next copy
///   relative to `action_date` (idempotent against `existing_tasks`).
/// - Canceling an occurrence NEVER automatically spawns a duplicate; callers must
///   explicitly invoke [`create_next_copy`] when requested by the user.
/// - Reopening an occurrence or completing a [`RepeatMode::FixedSchedule`]
///   occurrence does not spawn an extra copy.
pub fn on_occurrence_lifecycle_transition(
    template: &RepeatTemplate,
    occurrence: &Task,
    new_lifecycle: LifecycleState,
    action_date: CalendarDate,
    existing_tasks: &[Task],
) -> Result<Option<OccurrenceSpawn>, DomainError> {
    let Some(meta) = occurrence.repeat_occurrence else {
        return Err(DomainError::InvalidTransition(
            "task is not a materialized repeat occurrence".to_string(),
        ));
    };
    if meta.template_id != template.id {
        return Err(DomainError::InvalidTransition(format!(
            "occurrence belongs to template {}, not {}",
            meta.template_id, template.id
        )));
    }

    match new_lifecycle {
        LifecycleState::Completed { .. } if template.mode == RepeatMode::AfterCompletion => {
            spawn_after_completion_idempotent(template, action_date, existing_tasks, &[])
        }
        LifecycleState::Completed { .. }
        | LifecycleState::Canceled { .. }
        | LifecycleState::Open => Ok(None),
    }
}

/// Explicitly spawns the next occurrence copy (`CreateNextCopy` / early completion
/// or explicit replacement after cancellation).
///
/// Rejects paused or permanently stopped templates. For `FixedSchedule`, advances
/// past the latest existing occurrence date (or `reference_date` when none exist);
/// for `AfterCompletion`, steps from `reference_date`. Skips spawning if the
/// resulting deterministic occurrence already exists in `existing_tasks` or
/// `existing_projects`.
pub fn create_next_copy(
    template: &RepeatTemplate,
    reference_date: CalendarDate,
    existing_tasks: &[Task],
    existing_projects: &[Project],
) -> Result<Option<OccurrenceSpawn>, DomainError> {
    validate_cadence(&template.cadence)?;
    if template.stopped_at.is_some() {
        return Err(DomainError::InvalidTransition(
            "cannot create next copy for a permanently stopped repeat template".to_string(),
        ));
    }
    if template.paused {
        return Err(DomainError::InvalidTransition(
            "cannot create next copy for a paused repeat template".to_string(),
        ));
    }

    let base_date = match template.mode {
        RepeatMode::FixedSchedule => {
            latest_occurrence_date(template, existing_tasks, existing_projects)
                .map_or(reference_date, |latest| latest.max(reference_date))
        }
        RepeatMode::AfterCompletion => reference_date,
    };

    let Some(next_date) = next_occurrence_after(&template.cadence, base_date)? else {
        return Ok(None);
    };
    if template.end_date.is_some_and(|end| next_date > end) {
        return Ok(None);
    }

    let spawn = build_spawn(template, next_date)?;
    let target_uuid = spawn.entity_id.as_uuid();
    if entity_id_exists(target_uuid, existing_tasks, existing_projects) {
        return Ok(None);
    }
    Ok(Some(spawn))
}

/// Temporarily pauses occurrence generation for `template`.
///
/// Rejects templates that have already been permanently stopped.
pub fn pause_template(
    template: &RepeatTemplate,
    now: Timestamp,
) -> Result<TemplateLifecycleUpdate, DomainError> {
    if template.stopped_at.is_some() {
        return Err(DomainError::InvalidTransition(
            "cannot pause a permanently stopped repeat template".to_string(),
        ));
    }

    let mut updated = template.clone();
    updated.paused = true;
    updated.updated_at = now;

    Ok(TemplateLifecycleUpdate {
        action: DomainAction::PauseRepeatTemplate {
            template_id: updated.id,
            paused: true,
        },
        template: updated,
    })
}

/// Resumes occurrence generation for a paused `template`.
///
/// Rejects templates that have already been permanently stopped.
pub fn resume_template(
    template: &RepeatTemplate,
    now: Timestamp,
) -> Result<TemplateLifecycleUpdate, DomainError> {
    if template.stopped_at.is_some() {
        return Err(DomainError::InvalidTransition(
            "cannot resume a permanently stopped repeat template".to_string(),
        ));
    }

    let mut updated = template.clone();
    updated.paused = false;
    updated.updated_at = now;

    Ok(TemplateLifecycleUpdate {
        action: DomainAction::PauseRepeatTemplate {
            template_id: updated.id,
            paused: false,
        },
        template: updated,
    })
}

/// Permanently stops `template` from generating future occurrences.
///
/// Existing materialized occurrences remain intact as independent entities.
pub fn stop_template(
    template: &RepeatTemplate,
    now: Timestamp,
) -> Result<TemplateLifecycleUpdate, DomainError> {
    let mut updated = template.clone();
    updated.paused = false;
    updated.stopped_at = Some(template.stopped_at.unwrap_or(now));
    updated.updated_at = now;

    Ok(TemplateLifecycleUpdate {
        action: DomainAction::StopRepeatTemplate {
            template_id: updated.id,
        },
        template: updated,
    })
}

/// Forecasts non-materialized Upcoming dashed preview occurrences for `template`
/// across the inclusive window `from..=until`, anchoring cadence alignment at `from`.
///
/// For `FixedSchedule`, returns all projected occurrences within `from..=until`.
/// For `AfterCompletion`, returns at most the single next projected occurrence
/// (subsequent dates depend on actual completion). Paused or stopped templates
/// return an empty forecast.
pub fn forecast_upcoming(
    template: &RepeatTemplate,
    from: CalendarDate,
    until: CalendarDate,
) -> Result<Vec<RepeatForecast>, DomainError> {
    forecast_upcoming_from_anchor(template, from, from, until)
}

/// Forecasts non-materialized Upcoming dashed preview occurrences for `template`
/// across `from..=until`, preserving cadence alignment from `anchor_date`.
pub fn forecast_upcoming_from_anchor(
    template: &RepeatTemplate,
    anchor_date: CalendarDate,
    from: CalendarDate,
    until: CalendarDate,
) -> Result<Vec<RepeatForecast>, DomainError> {
    validate_cadence(&template.cadence)?;
    if template.paused || template.stopped_at.is_some() || from > until {
        return Ok(Vec::new());
    }

    let effective_until = match template.end_date {
        Some(end) => until.min(end),
        None => until,
    };
    if effective_until < from {
        return Ok(Vec::new());
    }

    let Some(mut cursor) = first_occurrence_on_or_after(&template.cadence, anchor_date)? else {
        return Ok(Vec::new());
    };

    let mut forecasts = Vec::new();
    while cursor <= effective_until {
        if cursor >= from {
            forecasts.push(build_forecast(template, cursor)?);
            if template.mode == RepeatMode::AfterCompletion
                || forecasts.len() >= MAX_FORECAST_ENTRIES
            {
                break;
            }
        }
        match next_occurrence_after(&template.cadence, cursor)? {
            Some(next) => cursor = next,
            None => break,
        }
    }

    Ok(forecasts)
}

/// Evaluates a conformance [`RecurrenceInput`] window (for both `FixedSchedule`
/// and `AfterCompletion`) and produces a [`RecurrenceExpected`] result.
pub fn evaluate_recurrence_window(
    input: &RecurrenceInput,
    catchup_cap: u16,
) -> Result<RecurrenceExpected, DomainError> {
    let template = &input.template;
    validate_cadence(&template.cadence)?;

    if template.paused || template.stopped_at.is_some() {
        return Ok(RecurrenceExpected {
            occurrences: Vec::new(),
            stopped_after_end_date: false,
        });
    }

    match template.mode {
        RepeatMode::FixedSchedule => {
            let empty = HashSet::new();
            let result = advance_fixed_template(
                template,
                input.anchor_date,
                &empty,
                input.evaluate_through,
                catchup_cap,
            )?;
            let occurrences = result
                .spawns
                .iter()
                .map(OccurrenceSpawn::to_expected_occurrence)
                .collect::<Result<Vec<_>, _>>()?;
            Ok(RecurrenceExpected {
                occurrences,
                stopped_after_end_date: result.stopped_after_end_date,
            })
        }
        RepeatMode::AfterCompletion => {
            let mut occurrences = Vec::new();
            let mut stopped_after_end_date = false;

            let Some(first_date) =
                first_occurrence_on_or_after(&template.cadence, input.anchor_date)?
            else {
                return Ok(RecurrenceExpected {
                    occurrences,
                    stopped_after_end_date,
                });
            };
            if template.end_date.is_some_and(|end| first_date > end) {
                return Ok(RecurrenceExpected {
                    occurrences,
                    stopped_after_end_date: true,
                });
            }
            if first_date > input.evaluate_through {
                return Ok(RecurrenceExpected {
                    occurrences,
                    stopped_after_end_date: false,
                });
            }

            let mut current = build_spawn(template, first_date)?;
            occurrences.push(current.to_expected_occurrence()?);

            let mut seen_ids = HashSet::new();
            seen_ids.insert(current.entity_id.as_uuid());

            loop {
                let completion = input.completions.iter().find(|event| {
                    event.occurrence_date == current.occurrence_date
                        && event.completed_on <= input.evaluate_through
                });
                let Some(event) = completion else {
                    break;
                };

                let Some(next_date) = next_occurrence_after(&template.cadence, event.completed_on)?
                else {
                    break;
                };
                if template.end_date.is_some_and(|end| next_date > end) {
                    stopped_after_end_date = true;
                    break;
                }
                if next_date > input.evaluate_through {
                    break;
                }

                let next_spawn = build_spawn(template, next_date)?;
                if !seen_ids.insert(next_spawn.entity_id.as_uuid()) {
                    break;
                }
                occurrences.push(next_spawn.to_expected_occurrence()?);
                current = next_spawn;
            }

            Ok(RecurrenceExpected {
                occurrences,
                stopped_after_end_date,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Documented Domain Constraint Validators
// ---------------------------------------------------------------------------

/// Constraint 1: Checklist items cannot be checked off on a [`RepeatTemplate`]
/// itself; only materialized occurrence tasks may have completed checklist items.
pub fn validate_checklist_toggle(
    is_repeat_template: bool,
    completed: bool,
) -> Result<(), DomainError> {
    if is_repeat_template && completed {
        return Err(DomainError::InvalidTransition(
            "checklist items cannot be checked off on a repeat template; only spawned occurrences can be checked off"
                .to_string(),
        ));
    }
    Ok(())
}

/// Constraint 2: Tasks inside a repeating project cannot have independent repeat
/// rules.
pub fn validate_task_not_in_repeating_project(
    task_parent: Option<TaskParent>,
    repeating_project_ids: &[ProjectId],
) -> Result<(), DomainError> {
    if let Some(TaskParent::Project { project_id, .. }) = task_parent
        && repeating_project_ids.contains(&project_id)
    {
        return Err(DomainError::InvalidTransition(format!(
            "task inside repeating project {project_id} cannot have an independent repeat rule"
        )));
    }
    Ok(())
}

/// Constraint 3: A materialized repeat occurrence cannot itself become a
/// [`RepeatTemplate`].
pub fn validate_task_can_become_repeat_template(
    task: &Task,
    repeating_project_ids: &[ProjectId],
) -> Result<(), DomainError> {
    if task.repeat_occurrence.is_some() {
        return Err(DomainError::InvalidTransition(
            "a materialized repeat occurrence cannot itself become a repeat template".to_string(),
        ));
    }
    validate_task_not_in_repeating_project(task.parent, repeating_project_ids)
}

/// Constraint 4: Editing a materialized occurrence updates only that occurrence
/// copy and NEVER mutates its parent [`RepeatTemplate`].
///
/// Accepts `&Task` without requiring or mutating any [`RepeatTemplate`], preserving
/// `repeat_occurrence` provenance on the returned copy.
pub fn apply_occurrence_edit(
    occurrence: &Task,
    title: Option<String>,
    notes: Option<String>,
    deadline: FieldPatch<CalendarDate>,
    updated_by: UserId,
    now: Timestamp,
) -> Result<Task, DomainError> {
    if occurrence.repeat_occurrence.is_none() {
        return Err(DomainError::InvalidTransition(
            "task is not a materialized repeat occurrence".to_string(),
        ));
    }

    let mut edited = occurrence.clone();
    if let Some(new_title) = title {
        edited.title = new_title;
    }
    if let Some(new_notes) = notes {
        edited.notes = new_notes;
    }
    match deadline {
        FieldPatch::Unchanged => {}
        FieldPatch::Set(date) => edited.deadline = Some(date),
        FieldPatch::Clear => edited.deadline = None,
    }
    edited.updated_by = updated_by;
    edited.updated_at = now;
    Ok(edited)
}

// ---------------------------------------------------------------------------
// Internal Helpers
// ---------------------------------------------------------------------------

fn build_spawn(
    template: &RepeatTemplate,
    occurrence_date: CalendarDate,
) -> Result<OccurrenceSpawn, DomainError> {
    let entity_id = occurrence_entity_id(template.id, template.target_kind, occurrence_date);
    let start_date = occurrence_date;
    let deadline = compute_deadline(occurrence_date, template.deadline_offset_days)?;

    Ok(OccurrenceSpawn {
        template_id: template.id,
        target_kind: template.target_kind,
        entity_id,
        occurrence_date,
        start_date,
        deadline,
        visible_in_today_on: start_date,
        title: template.title.clone(),
        notes: template.notes.clone(),
        parent: template.parent,
        reminder_time: template.reminder_time,
    })
}

fn build_forecast(
    template: &RepeatTemplate,
    occurrence_date: CalendarDate,
) -> Result<RepeatForecast, DomainError> {
    let entity_id = occurrence_entity_id(template.id, template.target_kind, occurrence_date);
    let start_date = occurrence_date;
    let deadline = compute_deadline(occurrence_date, template.deadline_offset_days)?;

    Ok(RepeatForecast {
        template_id: template.id,
        target_kind: template.target_kind,
        entity_id,
        occurrence_date,
        start_date,
        deadline,
        title: template.title.clone(),
        reminder_time: template.reminder_time,
    })
}

fn collect_existing_ids(existing_tasks: &[Task], existing_projects: &[Project]) -> HashSet<Uuid> {
    existing_tasks
        .iter()
        .map(|t| t.id.as_uuid())
        .chain(existing_projects.iter().map(|p| p.id.as_uuid()))
        .collect()
}

fn entity_id_exists(
    target_uuid: Uuid,
    existing_tasks: &[Task],
    existing_projects: &[Project],
) -> bool {
    existing_tasks.iter().any(|t| t.id.as_uuid() == target_uuid)
        || existing_projects
            .iter()
            .any(|p| p.id.as_uuid() == target_uuid)
}

fn latest_occurrence_date(
    template: &RepeatTemplate,
    existing_tasks: &[Task],
    existing_projects: &[Project],
) -> Option<CalendarDate> {
    match template.target_kind {
        RepeatTargetKind::Task => existing_tasks
            .iter()
            .filter_map(|task| task.repeat_occurrence)
            .filter(|meta| meta.template_id == template.id)
            .map(|meta| meta.occurrence_date)
            .max(),
        RepeatTargetKind::Project => existing_projects
            .iter()
            .filter_map(|project| infer_project_occurrence_date(template, project))
            .max(),
    }
}

fn infer_project_occurrence_date(
    template: &RepeatTemplate,
    project: &Project,
) -> Option<CalendarDate> {
    if let PlanningBucket::Scheduled(candidate) = project.planning
        && project_occurrence_id(template.id, candidate) == project.id
    {
        return Some(candidate);
    }
    if let (Some(deadline), Some(offset)) = (project.deadline, template.deadline_offset_days)
        && let Ok(candidate) = start_date_for_deadline(deadline, offset)
        && project_occurrence_id(template.id, candidate) == project.id
    {
        return Some(candidate);
    }
    None
}

fn next_set_bit_from(mask: u8, start_bit: u8) -> Option<u8> {
    (start_bit..7).find(|&idx| (mask & (1u8 << idx)) != 0)
}

fn resolve_monthly_rule(year: i32, month: u8, day_rule: MonthlyDayRule) -> Option<CalendarDate> {
    if !(0..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    match day_rule {
        MonthlyDayRule::DayOfMonth { day } => {
            let max_day = days_in_month(year, month);
            if max_day == 0 {
                return None;
            }
            let clamped = day.min(max_day);
            CalendarDate::new(year, month, clamped).ok()
        }
        MonthlyDayRule::NthWeekday { weekday, nth } => {
            nth_weekday_of_month(year, month, weekday, nth)
        }
        MonthlyDayRule::LastWeekday { weekday } => last_weekday_of_month(year, month, weekday),
    }
}

fn add_months_ym(year: i32, month: u8, delta_months: i64) -> Option<(i32, u8)> {
    let total = i64::from(year) * 12 + i64::from(month - 1) + delta_months;
    let new_year = total.div_euclid(12);
    let new_month = (total.rem_euclid(12) + 1) as u8;
    if !(0..=9999).contains(&new_year) {
        return None;
    }
    Some((new_year as i32, new_month))
}

/// Collects up to the most recent `catchup_cap` due dates in
/// `first_date..=effective_until`, returning `(window, skipped_count, last_due_date)`.
fn collect_capped_due_dates(
    cadence: &RepeatCadence,
    first_date: CalendarDate,
    effective_until: CalendarDate,
    catchup_cap: u16,
) -> Result<(Vec<CalendarDate>, usize, CalendarDate), DomainError> {
    let cap = usize::from(catchup_cap);

    // O(1) fast-forward for Daily cadences over arbitrarily long hibernation spans.
    if let RepeatCadence::Daily { interval } = cadence {
        let interval_i64 = i64::from(*interval);
        let span = effective_until.days_since(first_date);
        let total_count = usize::try_from(span / interval_i64 + 1).unwrap_or(usize::MAX);
        let last_due = first_date.add_days(((total_count - 1) as i64 * interval_i64) as i32)?;

        if cap == 0 {
            return Ok((Vec::new(), total_count, last_due));
        }

        let skipped = total_count.saturating_sub(cap);
        let kept = total_count - skipped;
        let mut dates = Vec::with_capacity(kept);
        let mut cursor = first_date.add_days((skipped as i64 * interval_i64) as i32)?;
        for _ in 0..kept {
            dates.push(cursor);
            if dates.len() < kept {
                cursor = cursor.add_days(i32::from(*interval))?;
            }
        }
        return Ok((dates, skipped, last_due));
    }

    // O(catchup_cap) fast-forward for Weekly cadences over long hibernation spans.
    let (mut cursor, mut skipped) = match cadence {
        RepeatCadence::Weekly { interval, weekdays } => {
            let mask = weekday_bitmask(weekdays);
            let first_idx = first_date.weekday().index_from_monday();
            if let Ok(first_monday) = first_date.add_days(-i32::from(first_idx)) {
                let interval_i64 = i64::from(*interval);
                let active_weeks_apart =
                    (effective_until.days_since(first_monday) / 7) / interval_i64;
                let keep_weeks = i64::from(catchup_cap) + 2;

                if active_weeks_apart > keep_weeks {
                    let jump_weeks = active_weeks_apart - keep_weeks;
                    let per_week = usize::try_from(mask.count_ones()).unwrap_or(1);
                    let first_week_count = (first_idx..7)
                        .filter(|bit| (mask & (1u8 << bit)) != 0)
                        .count();
                    let skipped_before_jump =
                        first_week_count + usize::try_from(jump_weeks - 1).unwrap_or(0) * per_week;
                    let earliest_idx =
                        next_set_bit_from(mask, 0).expect("validated non-empty weekday mask");
                    let jumped_date = first_monday.add_days(
                        (jump_weeks * interval_i64 * 7 + i64::from(earliest_idx)) as i32,
                    )?;
                    (jumped_date, skipped_before_jump)
                } else {
                    (first_date, 0)
                }
            } else {
                (first_date, 0)
            }
        }
        _ => (first_date, 0),
    };

    let mut window = VecDeque::with_capacity(cap.min(256));
    let mut last_due = first_date;

    while cursor <= effective_until {
        last_due = cursor;
        if cap == 0 {
            skipped += 1;
        } else {
            if window.len() == cap {
                window.pop_front();
                skipped += 1;
            }
            window.push_back(cursor);
        }

        match next_occurrence_after(cadence, cursor)? {
            Some(next) => cursor = next,
            None => break,
        }
    }

    Ok((window.into_iter().collect(), skipped, last_due))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::str::FromStr;

    use uuid::Version;

    use super::*;
    use crate::model::AreaId;
    use crate::wire::{PROTOCOL_VERSION, RecurrenceSuite};

    fn contracts_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("contracts")
    }

    fn d(s: &str) -> CalendarDate {
        CalendarDate::from_str(s).unwrap()
    }

    fn base_template(mode: RepeatMode, cadence: RepeatCadence) -> RepeatTemplate {
        RepeatTemplate {
            id: RepeatTemplateId::from_uuid(
                Uuid::parse_str("01936c8a-0300-7000-8000-000000000099").unwrap(),
            ),
            target_kind: RepeatTargetKind::Task,
            title: "Recurring work".to_string(),
            notes: "Template notes".to_string(),
            parent: Some(TaskParent::Area(AreaId::new())),
            mode,
            cadence,
            deadline_offset_days: None,
            reminder_time: Some(LocalWallTime::new(9, 0).unwrap()),
            end_date: None,
            paused: false,
            stopped_at: None,
            created_by: UserId::new(),
            updated_at: Timestamp::from_millis(1_764_201_600_000),
        }
    }

    #[test]
    fn conformance_vector_03_recurrence_passes_100_percent() {
        let path = contracts_dir().join("vectors").join("03-recurrence.json");
        let raw = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let suite: RecurrenceSuite = serde_json::from_str(&raw)
            .unwrap_or_else(|e| panic!("failed to deserialize {}: {e}", path.display()));

        assert_eq!(suite.protocol_version, PROTOCOL_VERSION);
        assert_eq!(suite.suite_id, "03-recurrence");
        assert_eq!(suite.cases.len(), 5);

        for case in &suite.cases {
            let actual = evaluate_recurrence_window(&case.input, DEFAULT_CATCHUP_CAP)
                .unwrap_or_else(|e| panic!("case {} failed evaluation: {e}", case.id));
            assert_eq!(
                actual, case.expected,
                "conformance vector mismatch in case {}",
                case.id
            );

            // Byte-for-byte UUIDv5 determinism check for every occurrence.
            for occ in &actual.occurrences {
                let id_a = occurrence_id(case.input.template.id, occ.occurrence_date);
                let id_b =
                    deterministic_occurrence_uuid(case.input.template.id, occ.occurrence_date);
                assert_eq!(occ.task_id, id_a);
                assert_eq!(id_a, id_b);
                assert_eq!(id_a.as_uuid().get_version(), Some(Version::Sha1));
            }
        }
    }

    #[test]
    fn weekday_bitmask_and_multi_weekday_stepping() {
        // Unsorted with duplicates must normalize cleanly to Mon/Wed/Fri.
        let cadence = RepeatCadence::Weekly {
            interval: 2,
            weekdays: vec![Weekday::Fri, Weekday::Mon, Weekday::Wed, Weekday::Mon],
        };
        assert_eq!(
            weekday_bitmask(&[Weekday::Fri, Weekday::Mon, Weekday::Wed, Weekday::Mon]),
            0b001_0101
        );

        // Anchor on Tue 2026-11-03 -> first match is Wed 2026-11-04.
        let first = first_occurrence_on_or_after(&cadence, d("2026-11-03"))
            .unwrap()
            .unwrap();
        assert_eq!(first, d("2026-11-04"));

        let mut dates = vec![first];
        let mut cursor = first;
        for _ in 0..5 {
            cursor = next_occurrence_after(&cadence, cursor).unwrap().unwrap();
            dates.push(cursor);
        }
        assert_eq!(
            dates,
            vec![
                d("2026-11-04"), // Wed (week 0)
                d("2026-11-06"), // Fri (week 0)
                d("2026-11-16"), // Mon (week 2)
                d("2026-11-18"), // Wed (week 2)
                d("2026-11-20"), // Fri (week 2)
                d("2026-11-30"), // Mon (week 4)
            ]
        );

        // Anchor on Sat 2026-11-07 wraps to Mon 2026-11-09.
        assert_eq!(
            first_occurrence_on_or_after(&cadence, d("2026-11-07")).unwrap(),
            Some(d("2026-11-09"))
        );
    }

    #[test]
    fn monthly_nth_weekday_and_last_weekday_rules() {
        // 2nd Tuesday of every month.
        let second_tue = RepeatCadence::Monthly {
            interval: 1,
            day_rule: MonthlyDayRule::NthWeekday {
                weekday: Weekday::Tue,
                nth: 2,
            },
        };
        let d1 = first_occurrence_on_or_after(&second_tue, d("2026-11-01"))
            .unwrap()
            .unwrap();
        assert_eq!(d1, d("2026-11-10"));
        assert_eq!(
            next_occurrence_after(&second_tue, d1).unwrap(),
            Some(d("2026-12-08"))
        );
        // Anchor after 2nd Tuesday in Nov advances to Dec.
        assert_eq!(
            first_occurrence_on_or_after(&second_tue, d("2026-11-11")).unwrap(),
            Some(d("2026-12-08"))
        );

        // 5th Friday skips months that only have 4 Fridays (Nov 2026 has 4 Fridays, Oct 2026 has 5, Jan 2027 has 5).
        let fifth_fri = RepeatCadence::Monthly {
            interval: 1,
            day_rule: MonthlyDayRule::NthWeekday {
                weekday: Weekday::Fri,
                nth: 5,
            },
        };
        let oct = first_occurrence_on_or_after(&fifth_fri, d("2026-10-01"))
            .unwrap()
            .unwrap();
        assert_eq!(oct, d("2026-10-30"));
        assert_eq!(
            next_occurrence_after(&fifth_fri, oct).unwrap(),
            Some(d("2027-01-29"))
        );

        // Last Friday of every month.
        let last_fri = RepeatCadence::Monthly {
            interval: 1,
            day_rule: MonthlyDayRule::LastWeekday {
                weekday: Weekday::Fri,
            },
        };
        let nov = first_occurrence_on_or_after(&last_fri, d("2026-11-01"))
            .unwrap()
            .unwrap();
        assert_eq!(nov, d("2026-11-27"));
        assert_eq!(
            next_occurrence_after(&last_fri, nov).unwrap(),
            Some(d("2026-12-25"))
        );
    }

    #[test]
    fn yearly_nth_weekday_and_deadline_helpers() {
        // US Thanksgiving: 4th Thursday of November.
        let thanksgiving = RepeatCadence::Yearly {
            interval: 1,
            month: 11,
            day_rule: MonthlyDayRule::NthWeekday {
                weekday: Weekday::Thu,
                nth: 4,
            },
        };
        let t26 = first_occurrence_on_or_after(&thanksgiving, d("2026-01-01"))
            .unwrap()
            .unwrap();
        assert_eq!(t26, d("2026-11-26"));
        let t27 = next_occurrence_after(&thanksgiving, t26).unwrap().unwrap();
        assert_eq!(t27, d("2027-11-25"));

        // Deadline lead-time symmetry.
        let deadline = compute_deadline(d("2026-11-20"), Some(6)).unwrap().unwrap();
        assert_eq!(deadline, d("2026-11-26"));
        assert_eq!(
            start_date_for_deadline(deadline, 6).unwrap(),
            d("2026-11-20")
        );
    }

    #[test]
    fn advance_fixed_repeats_is_idempotent_and_respects_catchup_cap() {
        let mut tpl = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Daily { interval: 1 },
        );
        tpl.deadline_offset_days = Some(2);

        // Simulate 2-year offline hibernation (730+ missed daily copies) with DEFAULT_CATCHUP_CAP=30.
        let first_pass = advance_fixed_repeats_with_anchors(
            &[AnchoredTemplate {
                template: &tpl,
                anchor_date: d("2024-01-01"),
            }],
            &[],
            &[],
            d("2026-11-27"),
            DEFAULT_CATCHUP_CAP,
        )
        .unwrap();

        assert_eq!(first_pass.spawns.len(), usize::from(DEFAULT_CATCHUP_CAP));
        assert!(first_pass.skipped_by_catchup_cap > 1000);
        assert_eq!(
            first_pass.spawns.first().unwrap().occurrence_date,
            d("2026-10-29")
        );
        assert_eq!(
            first_pass.spawns.last().unwrap().occurrence_date,
            d("2026-11-27")
        );
        assert_eq!(
            first_pass.spawns.last().unwrap().deadline,
            Some(d("2026-11-29"))
        );

        // Materialize all spawned tasks and re-run on the same day -> strictly 0 new spawns.
        let now = Timestamp::from_millis(1_764_201_600_000);
        let existing_tasks: Vec<Task> = first_pass
            .spawns
            .iter()
            .map(|s| s.to_task(tpl.created_by, now).unwrap())
            .collect();

        let second_pass = advance_fixed_repeats_with_anchors(
            &[AnchoredTemplate {
                template: &tpl,
                anchor_date: d("2024-01-01"),
            }],
            &existing_tasks,
            &[],
            d("2026-11-27"),
            DEFAULT_CATCHUP_CAP,
        )
        .unwrap();
        assert!(second_pass.spawns.is_empty());

        // Also test advance_fixed_repeats (anchored via existing_tasks) advancing 1 day later.
        let next_day = advance_fixed_repeats(
            std::slice::from_ref(&tpl),
            &existing_tasks,
            &[],
            d("2026-11-28"),
            DEFAULT_CATCHUP_CAP,
        )
        .unwrap();
        assert_eq!(next_day.spawns.len(), 1);
        assert_eq!(next_day.spawns[0].occurrence_date, d("2026-11-28"));

        // Verify DomainAction emission for spawned task.
        let actions = next_day.to_domain_actions(std::slice::from_ref(&tpl), tpl.created_by);
        assert_eq!(actions.len(), 2);
        assert!(matches!(actions[0], DomainAction::CreateTask { .. }));
        assert!(matches!(
            actions[1],
            DomainAction::AssignPersonalPlan { .. }
        ));
    }

    #[test]
    fn weekly_fast_forward_matches_step_by_step_exactly() {
        let tpl = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Weekly {
                interval: 2,
                weekdays: vec![Weekday::Mon, Weekday::Thu],
            },
        );
        let anchor = d("2020-01-06");
        let today = d("2026-11-27");

        // Compute exact expected tail by naive stepping.
        let mut all = Vec::new();
        let mut cursor = first_occurrence_on_or_after(&tpl.cadence, anchor)
            .unwrap()
            .unwrap();
        while cursor <= today {
            all.push(cursor);
            cursor = next_occurrence_after(&tpl.cadence, cursor)
                .unwrap()
                .unwrap();
        }
        let expected_tail: Vec<CalendarDate> = all[all.len() - 10..].to_vec();
        let expected_skipped = all.len() - 10;

        let res = advance_fixed_template(&tpl, anchor, &HashSet::new(), today, 10).unwrap();
        let actual_dates: Vec<CalendarDate> =
            res.spawns.iter().map(|s| s.occurrence_date).collect();
        assert_eq!(actual_dates, expected_tail);
        assert_eq!(res.skipped_by_catchup_cap, expected_skipped);
    }

    #[test]
    fn after_completion_cancel_vs_complete_and_create_next_copy() {
        let tpl = base_template(
            RepeatMode::AfterCompletion,
            RepeatCadence::Daily { interval: 5 },
        );
        let now = Timestamp::from_millis(1_764_201_600_000);
        let initial = spawn_initial_occurrence(&tpl, d("2026-11-01"))
            .unwrap()
            .unwrap();
        let occ_task = initial.to_task(tpl.created_by, now).unwrap();

        // Canceling an occurrence must NOT automatically spawn a replacement copy.
        let on_cancel = on_occurrence_lifecycle_transition(
            &tpl,
            &occ_task,
            LifecycleState::Canceled { at: now },
            d("2026-11-03"),
            std::slice::from_ref(&occ_task),
        )
        .unwrap();
        assert!(on_cancel.is_none());

        // Explicit CreateNextCopy DOES spawn a replacement copy from reference_date.
        let manual_next =
            create_next_copy(&tpl, d("2026-11-03"), std::slice::from_ref(&occ_task), &[])
                .unwrap()
                .unwrap();
        assert_eq!(manual_next.occurrence_date, d("2026-11-08"));

        // Completing late shifts next copy from completion date.
        let on_complete = on_occurrence_lifecycle_transition(
            &tpl,
            &occ_task,
            LifecycleState::Completed { at: now },
            d("2026-11-04"),
            std::slice::from_ref(&occ_task),
        )
        .unwrap()
        .unwrap();
        assert_eq!(on_complete.occurrence_date, d("2026-11-09"));

        // Re-running completion with the spawned task already present is idempotent.
        let spawned_task = on_complete.to_task(tpl.created_by, now).unwrap();
        let dup = spawn_after_completion_idempotent(
            &tpl,
            d("2026-11-04"),
            &[occ_task, spawned_task],
            &[],
        )
        .unwrap();
        assert!(dup.is_none());
    }

    #[test]
    fn pause_resume_and_stop_lifecycle_helpers() {
        let tpl = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Daily { interval: 1 },
        );
        let t1 = Timestamp::from_millis(1_764_201_610_000);
        let t2 = Timestamp::from_millis(1_764_201_620_000);
        let t3 = Timestamp::from_millis(1_764_201_630_000);

        let paused = pause_template(&tpl, t1).unwrap();
        assert!(paused.template.paused);
        assert_eq!(
            paused.action,
            DomainAction::PauseRepeatTemplate {
                template_id: tpl.id,
                paused: true
            }
        );
        // Paused template generates no occurrences, no forecasts, and rejects CreateNextCopy.
        assert!(
            advance_fixed_template(
                &paused.template,
                d("2026-11-01"),
                &HashSet::new(),
                d("2026-11-05"),
                30
            )
            .unwrap()
            .spawns
            .is_empty()
        );
        assert!(
            forecast_upcoming(&paused.template, d("2026-11-01"), d("2026-11-05"))
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            create_next_copy(&paused.template, d("2026-11-05"), &[], &[]),
            Err(DomainError::InvalidTransition(_))
        ));

        let resumed = resume_template(&paused.template, t2).unwrap();
        assert!(!resumed.template.paused);
        assert_eq!(
            resumed.action,
            DomainAction::PauseRepeatTemplate {
                template_id: tpl.id,
                paused: false
            }
        );
        assert_eq!(
            forecast_upcoming(&resumed.template, d("2026-11-01"), d("2026-11-03"))
                .unwrap()
                .len(),
            3
        );

        let stopped = stop_template(&resumed.template, t3).unwrap();
        assert_eq!(stopped.template.stopped_at, Some(t3));
        assert!(!stopped.template.paused);
        assert_eq!(
            stopped.action,
            DomainAction::StopRepeatTemplate {
                template_id: tpl.id
            }
        );
        // Permanently stopped template cannot be paused, resumed, or spawn copies.
        assert!(matches!(
            pause_template(&stopped.template, t3),
            Err(DomainError::InvalidTransition(_))
        ));
        assert!(matches!(
            resume_template(&stopped.template, t3),
            Err(DomainError::InvalidTransition(_))
        ));
        assert!(matches!(
            create_next_copy(&stopped.template, d("2026-11-05"), &[], &[]),
            Err(DomainError::InvalidTransition(_))
        ));
        assert!(
            forecast_upcoming(&stopped.template, d("2026-11-01"), d("2026-11-05"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn forecast_upcoming_handles_fixed_after_completion_and_end_date() {
        let mut fixed = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Weekly {
                interval: 1,
                weekdays: vec![Weekday::Mon, Weekday::Wed],
            },
        );
        fixed.end_date = Some(d("2026-11-11"));
        fixed.deadline_offset_days = Some(1);

        let previews = forecast_upcoming(&fixed, d("2026-11-02"), d("2026-11-30")).unwrap();
        let dates: Vec<CalendarDate> = previews.iter().map(|p| p.occurrence_date).collect();
        assert_eq!(
            dates,
            vec![
                d("2026-11-02"),
                d("2026-11-04"),
                d("2026-11-09"),
                d("2026-11-11"),
            ]
        );
        assert_eq!(previews[0].deadline, Some(d("2026-11-03")));

        // AfterCompletion forecasts only the next single projected occurrence.
        let after = base_template(
            RepeatMode::AfterCompletion,
            RepeatCadence::Daily { interval: 3 },
        );
        let after_previews = forecast_upcoming(&after, d("2026-11-01"), d("2026-11-30")).unwrap();
        assert_eq!(after_previews.len(), 1);
        assert_eq!(after_previews[0].occurrence_date, d("2026-11-01"));
    }

    #[test]
    fn project_repeat_occurrence_ids_are_deterministic_and_distinct_from_tasks() {
        let mut tpl = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::DayOfMonth { day: 1 },
            },
        );
        tpl.target_kind = RepeatTargetKind::Project;

        let spawn = spawn_initial_occurrence(&tpl, d("2026-11-01"))
            .unwrap()
            .unwrap();
        let proj_id = spawn.project_id().unwrap();
        let task_id = occurrence_id(tpl.id, d("2026-11-01"));
        assert_eq!(proj_id, project_occurrence_id(tpl.id, d("2026-11-01")));
        assert_ne!(proj_id.as_uuid(), task_id.as_uuid());
        assert_eq!(proj_id.as_uuid().get_version(), Some(Version::Sha1));

        let actions = spawn.to_domain_actions(tpl.created_by);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0], DomainAction::CreateProject { .. }));
    }

    #[test]
    fn project_repeat_spawning_is_idempotent_and_anchored_across_all_spawners() {
        let now = Timestamp::from_millis(1_764_201_600_000);
        let mut fixed_proj = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::DayOfMonth { day: 1 },
            },
        );
        fixed_proj.target_kind = RepeatTargetKind::Project;
        fixed_proj.deadline_offset_days = Some(5);

        // 1. advance_fixed_repeats_with_anchors spawns Nov 1 and Dec 1, then deduplicates both.
        let pass1 = advance_fixed_repeats_with_anchors(
            &[AnchoredTemplate {
                template: &fixed_proj,
                anchor_date: d("2026-11-01"),
            }],
            &[],
            &[],
            d("2026-12-15"),
            DEFAULT_CATCHUP_CAP,
        )
        .unwrap();
        assert_eq!(pass1.spawns.len(), 2);
        let mut projects: Vec<Project> = pass1
            .spawns
            .iter()
            .map(|s| s.to_project(fixed_proj.created_by, now).unwrap())
            .collect();

        let pass2 = advance_fixed_repeats_with_anchors(
            &[AnchoredTemplate {
                template: &fixed_proj,
                anchor_date: d("2026-11-01"),
            }],
            &[],
            &projects,
            d("2026-12-15"),
            DEFAULT_CATCHUP_CAP,
        )
        .unwrap();
        assert!(pass2.spawns.is_empty());

        // 2. advance_fixed_repeats anchors from existing projects (even if planning moved to Active
        //    while deadline remains intact) and spawns only Jan 1 + Feb 1.
        projects[1].planning = PlanningBucket::Active;
        let pass3 = advance_fixed_repeats(
            std::slice::from_ref(&fixed_proj),
            &[],
            &projects,
            d("2027-02-05"),
            DEFAULT_CATCHUP_CAP,
        )
        .unwrap();
        let pass3_dates: Vec<CalendarDate> =
            pass3.spawns.iter().map(|s| s.occurrence_date).collect();
        assert_eq!(pass3_dates, vec![d("2027-01-01"), d("2027-02-01")]);

        projects.extend(
            pass3
                .spawns
                .iter()
                .map(|s| s.to_project(fixed_proj.created_by, now).unwrap()),
        );
        let pass4 = advance_fixed_repeats(
            std::slice::from_ref(&fixed_proj),
            &[],
            &projects,
            d("2027-02-05"),
            DEFAULT_CATCHUP_CAP,
        )
        .unwrap();
        assert!(pass4.spawns.is_empty());

        // 3. create_next_copy on FixedSchedule project template anchors past latest existing (Feb 1 -> Mar 1).
        let next_copy = create_next_copy(&fixed_proj, d("2026-11-01"), &[], &projects)
            .unwrap()
            .unwrap();
        assert_eq!(next_copy.occurrence_date, d("2027-03-01"));

        // 4. AfterCompletion project template deduplicates via existing_projects in both
        //    spawn_after_completion_idempotent and create_next_copy.
        let mut after_proj = base_template(
            RepeatMode::AfterCompletion,
            RepeatCadence::Daily { interval: 10 },
        );
        after_proj.target_kind = RepeatTargetKind::Project;

        let spawned = spawn_after_completion_idempotent(&after_proj, d("2026-11-01"), &[], &[])
            .unwrap()
            .unwrap();
        assert_eq!(spawned.occurrence_date, d("2026-11-11"));
        let proj = spawned.to_project(after_proj.created_by, now).unwrap();

        assert!(
            spawn_after_completion_idempotent(
                &after_proj,
                d("2026-11-01"),
                &[],
                std::slice::from_ref(&proj),
            )
            .unwrap()
            .is_none()
        );
        assert!(
            create_next_copy(&after_proj, d("2026-11-01"), &[], &[proj])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn documented_domain_constraints_enforced() {
        // 1. Checklist items cannot be checked off on the template itself.
        assert!(validate_checklist_toggle(true, false).is_ok());
        assert!(matches!(
            validate_checklist_toggle(true, true),
            Err(DomainError::InvalidTransition(_))
        ));
        assert!(validate_checklist_toggle(false, true).is_ok());
        assert!(validate_checklist_toggle(false, false).is_ok());

        // 2. Tasks inside a repeating project cannot have independent repeat rules.
        let repeating_project = ProjectId::new();
        let normal_project = ProjectId::new();
        let now = Timestamp::from_millis(1_764_201_600_000);
        let user = UserId::new();

        let task_in_repeating_project = Task {
            id: TaskId::new(),
            title: "Subtask".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Project {
                project_id: repeating_project,
                heading_id: None,
            }),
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
            tag_ids: Vec::new(),
            created_at: now,
            updated_at: now,
        };
        assert!(matches!(
            validate_task_can_become_repeat_template(
                &task_in_repeating_project,
                &[repeating_project]
            ),
            Err(DomainError::InvalidTransition(_))
        ));
        assert!(
            validate_task_can_become_repeat_template(&task_in_repeating_project, &[normal_project])
                .is_ok()
        );

        // 3. A materialized occurrence cannot itself become a repeat template.
        let tpl = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Daily { interval: 7 },
        );
        let spawn = spawn_initial_occurrence(&tpl, d("2026-11-01"))
            .unwrap()
            .unwrap();
        let occ_task = spawn.to_task(user, now).unwrap();
        assert!(matches!(
            validate_task_can_become_repeat_template(&occ_task, &[]),
            Err(DomainError::InvalidTransition(_))
        ));

        // 4. Editing a spawned occurrence NEVER mutates the parent RepeatTemplate.
        let tpl_snapshot = tpl.clone();
        let edited = apply_occurrence_edit(
            &occ_task,
            Some("Edited single copy".to_string()),
            Some("One-off notes".to_string()),
            FieldPatch::Set(d("2026-11-05")),
            user,
            Timestamp::from_millis(1_764_201_700_000),
        )
        .unwrap();
        assert_eq!(edited.title, "Edited single copy");
        assert_eq!(edited.notes, "One-off notes");
        assert_eq!(edited.deadline, Some(d("2026-11-05")));
        assert_eq!(edited.repeat_occurrence, occ_task.repeat_occurrence);
        assert_eq!(tpl, tpl_snapshot);

        // Subsequent occurrence spawned from the template still uses the original prototype.
        let next = create_next_copy(&tpl, d("2026-11-01"), &[edited], &[])
            .unwrap()
            .unwrap();
        assert_eq!(next.title, tpl.title);
        assert_eq!(next.notes, tpl.notes);
        assert_eq!(next.deadline, None);
    }

    #[test]
    fn invalid_cadences_are_rejected() {
        assert!(matches!(
            validate_cadence(&RepeatCadence::Daily { interval: 0 }),
            Err(DomainError::InvalidInput(_))
        ));
        assert!(matches!(
            validate_cadence(&RepeatCadence::Weekly {
                interval: 1,
                weekdays: vec![],
            }),
            Err(DomainError::InvalidInput(_))
        ));
        assert!(matches!(
            validate_cadence(&RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::DayOfMonth { day: 0 },
            }),
            Err(DomainError::InvalidInput(_))
        ));
        assert!(matches!(
            validate_cadence(&RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::NthWeekday {
                    weekday: Weekday::Mon,
                    nth: 6,
                },
            }),
            Err(DomainError::InvalidInput(_))
        ));
        assert!(matches!(
            validate_cadence(&RepeatCadence::Yearly {
                interval: 1,
                month: 13,
                day_rule: MonthlyDayRule::DayOfMonth { day: 1 },
            }),
            Err(DomainError::InvalidInput(_))
        ));
    }

    #[test]
    fn edge_cases_zero_cap_future_anchor_end_date_and_forecast_alignment() {
        let mut daily = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Daily { interval: 1 },
        );

        // Zero catchup cap emits nothing while still reporting trimmed count.
        let zero_cap =
            advance_fixed_template(&daily, d("2026-11-01"), &HashSet::new(), d("2026-11-05"), 0)
                .unwrap();
        assert!(zero_cap.spawns.is_empty());
        assert_eq!(zero_cap.skipped_by_catchup_cap, 5);

        // Anchor in the future spawns nothing and is not marked exhausted.
        daily.end_date = Some(d("2026-11-20"));
        let future = advance_fixed_template(
            &daily,
            d("2026-11-10"),
            &HashSet::new(),
            d("2026-11-05"),
            30,
        )
        .unwrap();
        assert!(future.spawns.is_empty());
        assert!(!future.stopped_after_end_date);

        // AfterCompletion respects inclusive end_date and stops past it.
        let mut after = base_template(
            RepeatMode::AfterCompletion,
            RepeatCadence::Daily { interval: 7 },
        );
        after.end_date = Some(d("2026-11-10"));
        let on_end = spawn_after_completion(&after, d("2026-11-03")).unwrap();
        assert_eq!(on_end.unwrap().occurrence_date, d("2026-11-10"));
        let past_end = spawn_after_completion(&after, d("2026-11-04")).unwrap();
        assert!(past_end.is_none());

        // forecast_upcoming_from_anchor preserves interval=2 alignment across window start.
        let biweekly = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Weekly {
                interval: 2,
                weekdays: vec![Weekday::Mon],
            },
        );
        let aligned = forecast_upcoming_from_anchor(
            &biweekly,
            d("2026-11-02"),
            d("2026-11-09"),
            d("2026-11-30"),
        )
        .unwrap();
        let aligned_dates: Vec<CalendarDate> = aligned.iter().map(|f| f.occurrence_date).collect();
        assert_eq!(aligned_dates, vec![d("2026-11-16"), d("2026-11-30")]);

        // Year 0000-01-01 boundary on Weekly cadence never panics or errors.
        let weekly_y0 = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Weekly {
                interval: 1,
                weekdays: vec![Weekday::Sat],
            },
        );
        let y0_res = advance_fixed_template(
            &weekly_y0,
            d("0000-01-01"),
            &HashSet::new(),
            d("0000-01-15"),
            30,
        )
        .unwrap();
        assert_eq!(y0_res.spawns.len(), 3);
    }

    #[test]
    fn invalid_cadence_variants_and_entry_points_rejected() {
        let bad_cadences = [
            RepeatCadence::Daily { interval: 0 },
            RepeatCadence::Weekly {
                interval: 0,
                weekdays: vec![Weekday::Mon],
            },
            RepeatCadence::Weekly {
                interval: 2,
                weekdays: vec![],
            },
            RepeatCadence::Monthly {
                interval: 0,
                day_rule: MonthlyDayRule::DayOfMonth { day: 15 },
            },
            RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::DayOfMonth { day: 32 },
            },
            RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::NthWeekday {
                    weekday: Weekday::Fri,
                    nth: 0,
                },
            },
            RepeatCadence::Yearly {
                interval: 0,
                month: 2,
                day_rule: MonthlyDayRule::DayOfMonth { day: 29 },
            },
            RepeatCadence::Yearly {
                interval: 1,
                month: 0,
                day_rule: MonthlyDayRule::DayOfMonth { day: 1 },
            },
        ];

        for cadence in bad_cadences {
            assert!(matches!(
                first_occurrence_on_or_after(&cadence, d("2026-11-01")),
                Err(DomainError::InvalidInput(_))
            ));
            assert!(matches!(
                next_occurrence_after(&cadence, d("2026-11-01")),
                Err(DomainError::InvalidInput(_))
            ));
            let tpl = base_template(RepeatMode::FixedSchedule, cadence.clone());
            assert!(matches!(
                spawn_initial_occurrence(&tpl, d("2026-11-01")),
                Err(DomainError::InvalidInput(_))
            ));
            assert!(matches!(
                advance_fixed_template(&tpl, d("2026-11-01"), &HashSet::new(), d("2026-11-10"), 10),
                Err(DomainError::InvalidInput(_))
            ));
            assert!(matches!(
                create_next_copy(&tpl, d("2026-11-01"), &[], &[]),
                Err(DomainError::InvalidInput(_))
            ));
            assert!(matches!(
                forecast_upcoming(&tpl, d("2026-11-01"), d("2026-11-10")),
                Err(DomainError::InvalidInput(_))
            ));
            let after_tpl = base_template(RepeatMode::AfterCompletion, cadence);
            assert!(matches!(
                spawn_after_completion(&after_tpl, d("2026-11-01")),
                Err(DomainError::InvalidInput(_))
            ));
        }
    }

    #[test]
    fn year_rollover_century_leap_years_and_upper_date_bounds() {
        // Daily rollover across Dec -> Jan.
        assert_eq!(
            next_occurrence_after(&RepeatCadence::Daily { interval: 5 }, d("2026-12-30")).unwrap(),
            Some(d("2027-01-04"))
        );

        // Weekly multi-weekday rollover across Dec -> Jan with interval = 2.
        let biweekly = RepeatCadence::Weekly {
            interval: 2,
            weekdays: vec![Weekday::Mon, Weekday::Wed, Weekday::Fri],
        };
        assert_eq!(
            next_occurrence_after(&biweekly, d("2026-12-30")).unwrap(),
            Some(d("2027-01-01"))
        );
        assert_eq!(
            next_occurrence_after(&biweekly, d("2027-01-01")).unwrap(),
            Some(d("2027-01-11"))
        );

        // Monthly rollover Dec 31 -> Jan 31 -> Feb 28 (non-leap) and Nov 30 + 3mo -> Feb 29 (leap).
        let monthly_31 = RepeatCadence::Monthly {
            interval: 1,
            day_rule: MonthlyDayRule::DayOfMonth { day: 31 },
        };
        assert_eq!(
            next_occurrence_after(&monthly_31, d("2026-12-31")).unwrap(),
            Some(d("2027-01-31"))
        );
        assert_eq!(
            next_occurrence_after(&monthly_31, d("2027-01-31")).unwrap(),
            Some(d("2027-02-28"))
        );
        let quarterly_31 = RepeatCadence::Monthly {
            interval: 3,
            day_rule: MonthlyDayRule::DayOfMonth { day: 31 },
        };
        assert_eq!(
            next_occurrence_after(&quarterly_31, d("2027-11-30")).unwrap(),
            Some(d("2028-02-29"))
        );

        // Yearly Feb 29 across century boundaries: 2000 is leap, 2100 is non-leap.
        let yearly_feb29 = RepeatCadence::Yearly {
            interval: 4,
            month: 2,
            day_rule: MonthlyDayRule::DayOfMonth { day: 29 },
        };
        assert_eq!(
            next_occurrence_after(&yearly_feb29, d("1996-02-29")).unwrap(),
            Some(d("2000-02-29"))
        );
        assert_eq!(
            next_occurrence_after(&yearly_feb29, d("2096-02-29")).unwrap(),
            Some(d("2100-02-28"))
        );
        assert_eq!(
            next_occurrence_after(&yearly_feb29, d("2100-02-28")).unwrap(),
            Some(d("2104-02-29"))
        );

        // Year 9999 upper boundary returns Ok(None) cleanly across all cadences.
        let max_date = d("9999-12-31");
        assert_eq!(
            next_occurrence_after(&RepeatCadence::Daily { interval: 1 }, max_date).unwrap(),
            None
        );
        assert_eq!(
            next_occurrence_after(
                &RepeatCadence::Weekly {
                    interval: 1,
                    weekdays: vec![Weekday::Mon],
                },
                max_date
            )
            .unwrap(),
            None
        );
        assert_eq!(
            first_occurrence_on_or_after(
                &RepeatCadence::Weekly {
                    interval: 1,
                    weekdays: vec![Weekday::Mon],
                },
                max_date
            )
            .unwrap(),
            None
        );
        assert_eq!(next_occurrence_after(&monthly_31, max_date).unwrap(), None);
        assert_eq!(
            first_occurrence_on_or_after(
                &RepeatCadence::Monthly {
                    interval: 1,
                    day_rule: MonthlyDayRule::DayOfMonth { day: 15 },
                },
                max_date
            )
            .unwrap(),
            None
        );
        assert_eq!(
            next_occurrence_after(&yearly_feb29, max_date).unwrap(),
            None
        );
        assert_eq!(
            first_occurrence_on_or_after(&yearly_feb29, max_date).unwrap(),
            None
        );
    }

    #[test]
    fn catchup_cap_zero_and_weekly_fast_forward_non_monday_anchor() {
        // Non-Monday anchor (Fri 2020-01-10) with Tue/Fri interval=3 matches naive stepping
        // both for cap > 0 and cap == 0 across fast-forward boundary.
        let weekly = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Weekly {
                interval: 3,
                weekdays: vec![Weekday::Tue, Weekday::Fri],
            },
        );
        let anchor = d("2020-01-10");
        let today = d("2026-11-27");

        let mut all = Vec::new();
        let mut cursor = first_occurrence_on_or_after(&weekly.cadence, anchor)
            .unwrap()
            .unwrap();
        while cursor <= today {
            all.push(cursor);
            cursor = next_occurrence_after(&weekly.cadence, cursor)
                .unwrap()
                .unwrap();
        }

        let capped = advance_fixed_template(&weekly, anchor, &HashSet::new(), today, 7).unwrap();
        let actual_dates: Vec<CalendarDate> =
            capped.spawns.iter().map(|s| s.occurrence_date).collect();
        assert_eq!(actual_dates, all[all.len() - 7..]);
        assert_eq!(capped.skipped_by_catchup_cap, all.len() - 7);

        let zero_weekly =
            advance_fixed_template(&weekly, anchor, &HashSet::new(), today, 0).unwrap();
        assert!(zero_weekly.spawns.is_empty());
        assert_eq!(zero_weekly.skipped_by_catchup_cap, all.len());

        // catchup_cap = 0 on Monthly and Yearly cadences.
        let monthly = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::DayOfMonth { day: 31 },
            },
        );
        let zero_monthly = advance_fixed_template(
            &monthly,
            d("2025-01-31"),
            &HashSet::new(),
            d("2025-04-30"),
            0,
        )
        .unwrap();
        assert!(zero_monthly.spawns.is_empty());
        assert_eq!(zero_monthly.skipped_by_catchup_cap, 4);

        let mut yearly = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Yearly {
                interval: 1,
                month: 2,
                day_rule: MonthlyDayRule::DayOfMonth { day: 29 },
            },
        );
        yearly.end_date = Some(d("2026-02-28"));
        let zero_yearly = advance_fixed_template(
            &yearly,
            d("2024-02-29"),
            &HashSet::new(),
            d("2028-03-01"),
            0,
        )
        .unwrap();
        assert!(zero_yearly.spawns.is_empty());
        assert_eq!(zero_yearly.skipped_by_catchup_cap, 3);
        assert!(zero_yearly.stopped_after_end_date);
    }

    #[test]
    fn forecast_window_boundaries_and_project_forecasts() {
        let mut tpl = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Weekly {
                interval: 1,
                weekdays: vec![Weekday::Mon, Weekday::Fri],
            },
        );

        // Inverted window (from > until) returns empty.
        assert!(
            forecast_upcoming(&tpl, d("2026-11-10"), d("2026-11-05"))
                .unwrap()
                .is_empty()
        );

        // Single-day window hit (Mon 2026-11-02) vs miss (Tue 2026-11-03).
        let hit = forecast_upcoming(&tpl, d("2026-11-02"), d("2026-11-02")).unwrap();
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].occurrence_date, d("2026-11-02"));
        assert!(
            forecast_upcoming(&tpl, d("2026-11-03"), d("2026-11-03"))
                .unwrap()
                .is_empty()
        );

        // Anchor past window end returns empty.
        assert!(
            forecast_upcoming_from_anchor(&tpl, d("2026-12-01"), d("2026-11-01"), d("2026-11-30"))
                .unwrap()
                .is_empty()
        );

        // end_date before window start returns empty; end_date == from is inclusive.
        tpl.end_date = Some(d("2026-11-01"));
        assert!(
            forecast_upcoming(&tpl, d("2026-11-02"), d("2026-11-30"))
                .unwrap()
                .is_empty()
        );
        tpl.end_date = Some(d("2026-11-02"));
        let on_from = forecast_upcoming(&tpl, d("2026-11-02"), d("2026-11-30")).unwrap();
        assert_eq!(on_from.len(), 1);
        assert_eq!(on_from[0].occurrence_date, d("2026-11-02"));

        // Project-targeted template forecasts deterministic Project entity IDs.
        tpl.end_date = None;
        tpl.target_kind = RepeatTargetKind::Project;
        let proj_forecasts = forecast_upcoming(&tpl, d("2026-11-02"), d("2026-11-06")).unwrap();
        assert_eq!(proj_forecasts.len(), 2);
        assert_eq!(
            proj_forecasts[0].entity_id,
            OccurrenceEntityId::Project(project_occurrence_id(tpl.id, d("2026-11-02")))
        );

        // Unbounded daily window is bounded by MAX_FORECAST_ENTRIES safety guard.
        let daily = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Daily { interval: 1 },
        );
        let bounded = forecast_upcoming(&daily, d("2020-01-01"), d("2060-01-01")).unwrap();
        assert_eq!(bounded.len(), MAX_FORECAST_ENTRIES);
    }

    #[test]
    fn lifecycle_transition_and_conversion_error_paths() {
        let now = Timestamp::from_millis(1_764_201_600_000);
        let user = UserId::new();
        let fixed_tpl = base_template(
            RepeatMode::FixedSchedule,
            RepeatCadence::Daily { interval: 1 },
        );
        let mut other_tpl = base_template(
            RepeatMode::AfterCompletion,
            RepeatCadence::Daily { interval: 3 },
        );
        other_tpl.id = RepeatTemplateId::new();

        let spawn = spawn_initial_occurrence(&fixed_tpl, d("2026-11-01"))
            .unwrap()
            .unwrap();
        let occ_task = spawn.to_task(user, now).unwrap();

        // Completing or reopening a FixedSchedule occurrence does not auto-spawn.
        assert!(
            on_occurrence_lifecycle_transition(
                &fixed_tpl,
                &occ_task,
                LifecycleState::Completed { at: now },
                d("2026-11-01"),
                std::slice::from_ref(&occ_task),
            )
            .unwrap()
            .is_none()
        );
        assert!(
            on_occurrence_lifecycle_transition(
                &fixed_tpl,
                &occ_task,
                LifecycleState::Open,
                d("2026-11-01"),
                std::slice::from_ref(&occ_task),
            )
            .unwrap()
            .is_none()
        );

        // Mismatched template ID and non-occurrence tasks are rejected.
        assert!(matches!(
            on_occurrence_lifecycle_transition(
                &other_tpl,
                &occ_task,
                LifecycleState::Completed { at: now },
                d("2026-11-01"),
                &[],
            ),
            Err(DomainError::InvalidTransition(_))
        ));

        let mut plain_task = occ_task.clone();
        plain_task.repeat_occurrence = None;
        assert!(matches!(
            on_occurrence_lifecycle_transition(
                &fixed_tpl,
                &plain_task,
                LifecycleState::Completed { at: now },
                d("2026-11-01"),
                &[],
            ),
            Err(DomainError::InvalidTransition(_))
        ));
        assert!(matches!(
            apply_occurrence_edit(&plain_task, None, None, FieldPatch::Unchanged, user, now),
            Err(DomainError::InvalidTransition(_))
        ));

        // FieldPatch::Clear removes deadline on occurrence edit while keeping provenance.
        let with_deadline = apply_occurrence_edit(
            &occ_task,
            None,
            None,
            FieldPatch::Set(d("2026-11-10")),
            user,
            now,
        )
        .unwrap();
        let cleared =
            apply_occurrence_edit(&with_deadline, None, None, FieldPatch::Clear, user, now)
                .unwrap();
        assert_eq!(cleared.deadline, None);
        assert_eq!(cleared.repeat_occurrence, occ_task.repeat_occurrence);

        // spawn_after_completion rejects FixedSchedule templates.
        assert!(matches!(
            spawn_after_completion(&fixed_tpl, d("2026-11-01")),
            Err(DomainError::InvalidTransition(_))
        ));

        // Cross-kind OccurrenceSpawn conversion guards.
        assert!(matches!(
            spawn.to_project(user, now),
            Err(DomainError::InvalidTransition(_))
        ));
        let mut proj_tpl = fixed_tpl.clone();
        proj_tpl.target_kind = RepeatTargetKind::Project;
        let proj_spawn = spawn_initial_occurrence(&proj_tpl, d("2026-11-01"))
            .unwrap()
            .unwrap();
        assert!(matches!(
            proj_spawn.to_task(user, now),
            Err(DomainError::InvalidTransition(_))
        ));
        assert!(matches!(
            proj_spawn.to_user_task_plan(user, now),
            Err(DomainError::InvalidTransition(_))
        ));
        assert!(matches!(
            proj_spawn.to_expected_occurrence(),
            Err(DomainError::InvalidTransition(_))
        ));

        // stop_template called twice preserves original stopped_at timestamp.
        let t1 = Timestamp::from_millis(1_764_201_610_000);
        let t2 = Timestamp::from_millis(1_764_201_620_000);
        let s1 = stop_template(&fixed_tpl, t1).unwrap();
        let s2 = stop_template(&s1.template, t2).unwrap();
        assert_eq!(s2.template.stopped_at, Some(t1));

        // Tasks under a heading inside a repeating project are also rejected.
        let rep_proj = ProjectId::new();
        assert!(matches!(
            validate_task_not_in_repeating_project(
                Some(TaskParent::Project {
                    project_id: rep_proj,
                    heading_id: Some(crate::model::HeadingId::new()),
                }),
                &[rep_proj],
            ),
            Err(DomainError::InvalidTransition(_))
        ));
    }
}
