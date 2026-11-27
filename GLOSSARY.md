# OpenDing Domain Glossary

Canonical terminology for OpenDing's domain model, UI copy, APIs, and documentation. Keep strict semantic boundaries between adjacent concepts.

## Organization

**Task**:
An actionable unit of work with a lifecycle state, optional Markdown notes, optional schedule, and optional checklist items.
_Avoid_: Ticket, generic item, subtask, project step when a task is meant.

**Checklist Item**:
A lightweight step owned by a single task. It has text, completion state, and display order, but no independent start date, deadline, reminder, parent, or tags.
_Avoid_: Subtask, child task, nested task.

**Area**:
An ongoing area of responsibility that groups tasks and projects without a terminal completion state.
_Avoid_: Folder, project.

**Project**:
A finite goal that groups tasks (optionally under headings) and can itself reach completion or cancellation.
_Avoid_: Area, nested task, epic.

**Heading**:
A named section within a project that visually and structurally groups its tasks. Headings do not nest and are not independent tasks.
_Avoid_: Nested project, task parent, sub-project.

**Parent**:
The organizational container (an Area or a Project) that gives a task its structural home. Orthogonal to schedule and views.
_Avoid_: Schedule, view, folder.

**Direct Tag**:
A label explicitly attached to an item (Area, Project, or Task).
_Avoid_: Inherited tag.

**Inherited Tag**:
A label an item receives automatically from its organizational ancestors (its Project and/or Area). Inherited tags participate in filtering without duplicating direct tag assignments.
_Avoid_: Direct tag.

## Planning & Views

**View**:
A dynamic perspective over tasks (such as Inbox, Today, Upcoming, Anytime, Someday, or Logbook). Tasks can appear in overlapping views based on their state and plan.
_Avoid_: Folder, mutually exclusive list.

**Inbox**:
The capture queue for unprocessed tasks that have not yet been assigned an organizational parent or schedule.
_Avoid_: Unscheduled tasks, Anytime.

**Start Date**:
The calendar day on which a task becomes planned work and surfaces in Today.
_Avoid_: Deadline, appointment, reminder.

**Deadline**:
The hard calendar day by which a task must be finished. Independent of Start Date.
_Avoid_: Start date, reminder, alarm.

**Reminder**:
A time-specific notification associated with a planned task's start or scheduled attention moment.
_Avoid_: Deadline alarm, recurring snooze engine.

**This Evening**:
A dedicated section within Today for work deferred to later the same day.
_Avoid_: Separate top-level view, tomorrow.

**Someday**:
Deferred work kept out of active views (Anytime/Today) until intentionally revisited.
_Avoid_: Any task without a date.

## Collaboration

**Personal Today Overlay**:
Per-user daily planning state stored in `UserTaskPlan` keyed by `(user_id, task_id)`. In shared Areas and Projects, each collaborator maintains their own Today inclusion, This Evening flag, and manual Today ordering without mutating other collaborators' daily plans.
_Avoid_: Shared Today list, global daily sort order.

## Lifecycle & History

**Completion**:
The state marking a task or project as finished. Distinct from Logging and Trash.
_Avoid_: Logging, deletion.

**Cancellation**:
The state marking a task or project as intentionally abandoned rather than finished. Distinct from Completion and Trash.
_Avoid_: Completion, deletion.

**Logging**:
The action of archiving completed or canceled items into the Logbook while preserving history.
_Avoid_: Completion, Trash.

**Trash**:
Recoverable soft-deleted content, strictly separate from completed/logged work in the Logbook.
_Avoid_: Logbook, permanent erasure.

## Repetition & Integrations

**Repeat Template**:
The rule and prototype defining recurring work and when new instances are generated.
_Avoid_: Next occurrence.

**Occurrence**:
A concrete task instance materialized from a Repeat Template.
_Avoid_: Repeat template.

**External Reference (`external_ref`)**:
A typed link connecting an OpenDing task to an external system (such as an issue tracker or email thread) without coupling core domain tables to third-party schemas.
_Avoid_: Embedded integration fields on core task entities.
