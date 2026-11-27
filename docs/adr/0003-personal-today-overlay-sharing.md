# ADR 0003: Personal Today Overlay and Sharing Model

- **Status**: Accepted
- **Date**: 2026-11-27

## Context

Users want to collaborate on shared Areas and Projects (such as household responsibilities or small team deliverables) without sacrificing a calm personal daily plan. If "Today", "This Evening", and manual Today sort order were stored directly on the shared `Task` record, one collaborator planning their morning would overwrite another collaborator's Today view.

## Decision

1. **Container-level sharing with RBAC**: Sharing attaches at the Area or Project boundary with three explicit roles:
   - **Owner**: Full control, membership management, and container lifecycle.
   - **Editor**: Create, edit, organize, complete, cancel, and trash items within the shared container.
   - **Viewer**: Read-only access to shared items, while still permitted to manage their own personal overlay if applicable.
2. **Personal Today Overlay (`UserTaskPlan`)**: Per-user daily planning state is stored separately from the shared `Task` entity in `UserTaskPlan`, keyed by `(user_id, task_id)`:
   - Personal Today inclusion / deferral override.
   - Personal **This Evening** flag.
   - Personal manual ordering rank within Today (`today_order`).
3. **Shared task state remains unified**: Title, notes, checklist items, completion/cancellation status, parent, heading, start date, deadline, and tags synchronize across all members according to role permissions.

## Consequences

- Collaborators share a single source of truth for project structure and completion while keeping their Today view strictly personal.
- Sync authorization checks validate container membership for shared task operations and `(user_id)` ownership for `UserTaskPlan` operations.
- Queries for Today join or merge task state with the authenticated user's `UserTaskPlan` overlay inside `opending-core`.
