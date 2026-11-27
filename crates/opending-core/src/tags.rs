//! Hierarchical and inherited tag resolution, cycle validation, AND-filter
//! matching, and quick-key (`⌥1`–`⌥6`) slot helpers.
//!
//! All resolution functions are strictly derived and never mutate `Task::tag_ids`
//! or `Project::tag_ids`.

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::error::DomainError;
use crate::model::{Area, Project, Tag, TagId, Task, TaskParent};

/// Lowest quick-key tag shortcut slot (`⌥1`).
pub const QUICK_KEY_MIN_SLOT: u8 = 1;

/// Highest quick-key tag shortcut slot (`⌥6`).
pub const QUICK_KEY_MAX_SLOT: u8 = 6;

/// Total number of quick-key tag shortcut slots (`⌥1`–`⌥6`).
pub const QUICK_KEY_SLOT_COUNT: usize = 6;

/// Derived direct and inherited tag sets for a task or project.
///
/// Computed strictly on demand without mutating stored direct tag lists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedTags {
    /// Deduplicated tags attached directly to the item, in deterministic first-seen order.
    pub direct: Vec<TagId>,
    /// Deduplicated tags inherited from ancestor Area and/or Project
    /// (Area tags first, then Project tags, in deterministic first-seen order).
    pub inherited: Vec<TagId>,
}

impl ResolvedTags {
    /// Returns the deduplicated union of `direct` followed by `inherited` tags.
    #[must_use]
    pub fn effective(&self) -> Vec<TagId> {
        let mut seen = HashSet::with_capacity(self.direct.len() + self.inherited.len());
        let mut result = Vec::with_capacity(self.direct.len() + self.inherited.len());
        for &tag_id in self.direct.iter().chain(self.inherited.iter()) {
            if seen.insert(tag_id) {
                result.push(tag_id);
            }
        }
        result
    }

    /// Returns `true` if `tag_id` is present on either direct or inherited tags.
    #[must_use]
    pub fn contains(&self, tag_id: TagId) -> bool {
        self.direct.contains(&tag_id) || self.inherited.contains(&tag_id)
    }

    /// Returns `true` if any ID in `tag_ids` is present on either direct or inherited tags.
    #[must_use]
    pub fn contains_any(&self, tag_ids: &[TagId]) -> bool {
        tag_ids.iter().any(|&id| self.contains(id))
    }

    /// Returns `true` when the item has neither direct nor inherited tags.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.direct.is_empty() && self.inherited.is_empty()
    }
}

/// Binding of a quick-key shortcut slot (`1..=6`, `⌥1`–`⌥6`) to a tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickKeySlot {
    /// Shortcut slot number (`1..=6`).
    pub slot: u8,
    /// Bound tag identifier.
    pub tag_id: TagId,
    /// Display name of the bound tag.
    pub tag_name: String,
}

/// Computes derived direct and inherited tags for a [`Task`].
///
/// Inheritance order is deterministic:
/// 1. Direct tags from `task.tag_ids` (deduplicated, preserving first-seen order).
/// 2. Inherited tags from the owning [`Area`] (if any), followed by the owning [`Project`]
///    (if any), deduplicated in first-seen order.
///
/// Never mutates `task.tag_ids`.
#[must_use]
pub fn resolve_item_tags(task: &Task, projects: &[Project], areas: &[Area]) -> ResolvedTags {
    let direct = dedup_tag_ids(&task.tag_ids);
    let mut inherited = Vec::new();
    let mut seen_inherited = HashSet::new();

    match task.parent {
        None => {}
        Some(TaskParent::Area(area_id)) => {
            if let Some(area) = areas.iter().find(|a| a.id == area_id) {
                extend_unique(&mut inherited, &mut seen_inherited, &area.tag_ids);
            }
        }
        Some(TaskParent::Project { project_id, .. }) => {
            if let Some(project) = projects.iter().find(|p| p.id == project_id) {
                if let Some(area_id) = project.area_id
                    && let Some(area) = areas.iter().find(|a| a.id == area_id)
                {
                    extend_unique(&mut inherited, &mut seen_inherited, &area.tag_ids);
                }
                extend_unique(&mut inherited, &mut seen_inherited, &project.tag_ids);
            }
        }
    }

    ResolvedTags { direct, inherited }
}

/// Computes derived direct and inherited tags for a [`Project`].
///
/// Direct tags come from `project.tag_ids`; inherited tags come from the owning [`Area`].
#[must_use]
pub fn resolve_project_tags(project: &Project, areas: &[Area]) -> ResolvedTags {
    let direct = dedup_tag_ids(&project.tag_ids);
    let mut inherited = Vec::new();
    let mut seen_inherited = HashSet::new();

    if let Some(area_id) = project.area_id
        && let Some(area) = areas.iter().find(|a| a.id == area_id)
    {
        extend_unique(&mut inherited, &mut seen_inherited, &area.tag_ids);
    }

    ResolvedTags { direct, inherited }
}

/// Returns `true` if assigning `proposed_parent_id` as the parent of `tag_id`
/// would create a cycle (for example `A -> A` or `A -> B -> A`).
#[must_use]
pub fn would_create_tag_cycle(
    tags: &[Tag],
    tag_id: TagId,
    proposed_parent_id: Option<TagId>,
) -> bool {
    let Some(start) = proposed_parent_id else {
        return false;
    };
    if start == tag_id {
        return true;
    }

    let parent_by_id: HashMap<TagId, Option<TagId>> =
        tags.iter().map(|tag| (tag.id, tag.parent_id)).collect();

    let mut visited = HashSet::new();
    let mut cursor = Some(start);
    while let Some(current) = cursor {
        if current == tag_id {
            return true;
        }
        if !visited.insert(current) {
            return false;
        }
        cursor = parent_by_id.get(&current).copied().flatten();
    }

    false
}

/// Validates that assigning `proposed_parent_id` to `tag_id` neither creates a
/// cycle nor references a non-existent parent tag.
pub fn validate_tag_parent(
    tags: &[Tag],
    tag_id: TagId,
    proposed_parent_id: Option<TagId>,
) -> Result<(), DomainError> {
    let Some(parent_id) = proposed_parent_id else {
        return Ok(());
    };
    if would_create_tag_cycle(tags, tag_id, Some(parent_id)) {
        return Err(DomainError::InvalidInput(format!(
            "assigning parent tag {parent_id} to tag {tag_id} would create a cycle"
        )));
    }
    if !tags.iter().any(|tag| tag.id == parent_id) {
        return Err(DomainError::NotFound {
            entity: "tag",
            id: parent_id.to_string(),
        });
    }
    Ok(())
}

/// Expands `root_id` to include itself and all recursive descendant tags in
/// deterministic breadth-first order.
///
/// Cycle-safe even if `tags` contains corrupted circular parent links.
#[must_use]
pub fn expand_tag_descendants(tags: &[Tag], root_id: TagId) -> Vec<TagId> {
    let mut children_by_parent: HashMap<TagId, Vec<TagId>> = HashMap::new();
    for tag in tags {
        if let Some(parent_id) = tag.parent_id {
            children_by_parent
                .entry(parent_id)
                .or_default()
                .push(tag.id);
        }
    }

    let mut result = Vec::new();
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();

    visited.insert(root_id);
    queue.push_back(root_id);

    while let Some(current) = queue.pop_front() {
        result.push(current);
        if let Some(children) = children_by_parent.get(&current) {
            for &child_id in children {
                if visited.insert(child_id) {
                    queue.push_back(child_id);
                }
            }
        }
    }

    result
}

/// Expands each requested filter tag into its hierarchical descendant group.
#[must_use]
pub fn expand_tag_groups(tags: &[Tag], selected_tags: &[TagId]) -> Vec<Vec<TagId>> {
    selected_tags
        .iter()
        .map(|&root_id| expand_tag_descendants(tags, root_id))
        .collect()
}

/// Evaluates whether an item's [`ResolvedTags`] satisfy all `selected_tags`
/// under **AND** semantics, where each selected tag expands to include all of
/// its descendant tags and matches against both direct and inherited tags.
///
/// An empty `selected_tags` slice matches every item.
#[must_use]
pub fn matches_tag_filter(
    resolved: &ResolvedTags,
    selected_tags: &[TagId],
    all_tags: &[Tag],
) -> bool {
    if selected_tags.is_empty() {
        return true;
    }

    selected_tags.iter().all(|&selected_id| {
        let expanded = expand_tag_descendants(all_tags, selected_id);
        resolved.contains_any(&expanded)
    })
}

/// Validates that `slot` falls within the `⌥1`–`⌥6` quick-key range (`1..=6`).
pub fn validate_quick_key_slot(slot: u8) -> Result<u8, DomainError> {
    if (QUICK_KEY_MIN_SLOT..=QUICK_KEY_MAX_SLOT).contains(&slot) {
        Ok(slot)
    } else {
        Err(DomainError::InvalidInput(format!(
            "quick-key tag slot must be between {QUICK_KEY_MIN_SLOT} and {QUICK_KEY_MAX_SLOT}, got {slot}"
        )))
    }
}

/// Maps quick-key slots `1..=6` (`⌥1`–`⌥6`) to their assigned [`TagId`]s.
///
/// Index `0` corresponds to slot `1` (`⌥1`) and index `5` to slot `6` (`⌥6`).
/// Tags with `shortcut_slot` outside `1..=6` are ignored; if multiple tags claim
/// the same slot, the first tag in `tags` wins deterministically.
#[must_use]
pub fn quick_key_slots(tags: &[Tag]) -> [Option<TagId>; QUICK_KEY_SLOT_COUNT] {
    let mut slots = [None; QUICK_KEY_SLOT_COUNT];
    for tag in tags {
        if let Some(slot) = tag.shortcut_slot
            && (QUICK_KEY_MIN_SLOT..=QUICK_KEY_MAX_SLOT).contains(&slot)
        {
            let idx = usize::from(slot - QUICK_KEY_MIN_SLOT);
            if slots[idx].is_none() {
                slots[idx] = Some(tag.id);
            }
        }
    }
    slots
}

/// Looks up the [`Tag`] bound to a quick-key shortcut slot (`1..=6`, `⌥1`–`⌥6`).
#[must_use]
pub fn tag_for_quick_key(tags: &[Tag], slot: u8) -> Option<&Tag> {
    if !(QUICK_KEY_MIN_SLOT..=QUICK_KEY_MAX_SLOT).contains(&slot) {
        return None;
    }
    tags.iter().find(|tag| tag.shortcut_slot == Some(slot))
}

/// Returns ordered quick-key bindings (`1..=6`) with resolved tag names for UI display.
#[must_use]
pub fn quick_key_bindings(tags: &[Tag]) -> Vec<QuickKeySlot> {
    (QUICK_KEY_MIN_SLOT..=QUICK_KEY_MAX_SLOT)
        .filter_map(|slot| {
            tag_for_quick_key(tags, slot).map(|tag| QuickKeySlot {
                slot,
                tag_id: tag.id,
                tag_name: tag.name.clone(),
            })
        })
        .collect()
}

fn dedup_tag_ids(ids: &[TagId]) -> Vec<TagId> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        AreaId, LifecycleState, PlanningBucket, ProcessingState, ProjectId, TaskId, Timestamp,
        UserId,
    };
    use crate::wire::{ConformanceSuite, TagsAndSearchExpected, TagsAndSearchInput};

    const VECTOR_02_JSON: &str = include_str!("../../../contracts/vectors/02-tags-and-search.json");

    fn ts() -> Timestamp {
        Timestamp::from_millis(1_764_201_600_000)
    }

    fn make_tag(name: &str, parent_id: Option<TagId>, shortcut_slot: Option<u8>) -> Tag {
        Tag {
            id: TagId::new(),
            name: name.to_string(),
            parent_id,
            shortcut_slot,
            created_at: ts(),
            updated_at: ts(),
        }
    }

    fn make_task(parent: Option<TaskParent>, tag_ids: Vec<TagId>) -> Task {
        let user = UserId::new();
        Task {
            id: TaskId::new(),
            title: "Sample task".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent,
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
            tag_ids,
            created_at: ts(),
            updated_at: ts(),
        }
    }

    fn make_project(area_id: Option<AreaId>, tag_ids: Vec<TagId>) -> Project {
        let user = UserId::new();
        Project {
            id: ProjectId::new(),
            title: "Sample project".to_string(),
            notes: String::new(),
            area_id,
            planning: PlanningBucket::Active,
            deadline: None,
            evening_intent: false,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            tag_ids,
            created_by: user,
            updated_by: user,
            created_at: ts(),
            updated_at: ts(),
        }
    }

    fn make_area(tag_ids: Vec<TagId>) -> Area {
        let user = UserId::new();
        Area {
            id: AreaId::new(),
            name: "Sample area".to_string(),
            tag_ids,
            created_by: user,
            updated_by: user,
            created_at: ts(),
            updated_at: ts(),
        }
    }

    #[test]
    fn resolves_direct_and_inherited_tags_without_mutating_task() {
        let t_area = make_tag("Work", None, Some(1));
        let t_proj = make_tag("Priority", None, Some(2));
        let t_direct = make_tag("Rust", None, None);

        let area = make_area(vec![t_area.id, t_area.id]);
        let project = make_project(Some(area.id), vec![t_proj.id, t_area.id]);
        let task = make_task(
            Some(TaskParent::Project {
                project_id: project.id,
                heading_id: None,
            }),
            vec![t_direct.id, t_direct.id],
        );
        let original_direct = task.tag_ids.clone();

        let resolved = resolve_item_tags(
            &task,
            std::slice::from_ref(&project),
            std::slice::from_ref(&area),
        );
        assert_eq!(task.tag_ids, original_direct);
        assert_eq!(resolved.direct, vec![t_direct.id]);
        assert_eq!(resolved.inherited, vec![t_area.id, t_proj.id]);
        assert_eq!(
            resolved.effective(),
            vec![t_direct.id, t_area.id, t_proj.id]
        );

        let proj_resolved = resolve_project_tags(&project, &[area]);
        assert_eq!(proj_resolved.direct, vec![t_proj.id, t_area.id]);
        assert_eq!(proj_resolved.inherited, vec![t_area.id]);
        assert_eq!(proj_resolved.effective(), vec![t_proj.id, t_area.id]);
    }

    #[test]
    fn resolves_area_direct_parent_and_missing_parents_safely() {
        let t_area = make_tag("Home", None, None);
        let area = make_area(vec![t_area.id]);
        let task_in_area = make_task(Some(TaskParent::Area(area.id)), vec![]);
        let resolved = resolve_item_tags(&task_in_area, &[], &[area]);
        assert!(resolved.direct.is_empty());
        assert_eq!(resolved.inherited, vec![t_area.id]);

        let orphan = make_task(
            Some(TaskParent::Project {
                project_id: ProjectId::new(),
                heading_id: None,
            }),
            vec![],
        );
        assert!(resolve_item_tags(&orphan, &[], &[]).is_empty());
    }

    #[test]
    fn detects_self_two_node_and_deep_tag_cycles() {
        let a = make_tag("Work", None, None);
        let b = make_tag("Deep Work", Some(a.id), None);
        let c = make_tag("Rust", Some(b.id), None);
        let d = make_tag("Personal", None, None);
        let tags = vec![a.clone(), b.clone(), c.clone(), d.clone()];

        // Self-cycle A -> A
        assert!(would_create_tag_cycle(&tags, a.id, Some(a.id)));
        assert!(matches!(
            validate_tag_parent(&tags, a.id, Some(a.id)),
            Err(DomainError::InvalidInput(_))
        ));

        // Direct cycle A -> B -> A
        assert!(would_create_tag_cycle(&tags, a.id, Some(b.id)));
        assert!(validate_tag_parent(&tags, a.id, Some(b.id)).is_err());

        // Deep cycle A -> C -> B -> A
        assert!(would_create_tag_cycle(&tags, a.id, Some(c.id)));
        assert!(validate_tag_parent(&tags, a.id, Some(c.id)).is_err());

        // Valid reparenting A -> D and clearing parent
        assert!(!would_create_tag_cycle(&tags, a.id, Some(d.id)));
        assert!(validate_tag_parent(&tags, a.id, Some(d.id)).is_ok());
        assert!(!would_create_tag_cycle(&tags, c.id, None));
        assert!(validate_tag_parent(&tags, c.id, None).is_ok());

        // Missing parent tag rejected with NotFound
        let missing = TagId::new();
        assert!(matches!(
            validate_tag_parent(&tags, a.id, Some(missing)),
            Err(DomainError::NotFound { entity: "tag", .. })
        ));
    }

    #[test]
    fn cycle_detection_and_expansion_terminate_on_corrupted_cyclic_input() {
        let id_a = TagId::new();
        let id_b = TagId::new();
        let id_c = TagId::new();
        let tags = vec![
            Tag {
                id: id_a,
                name: "A".to_string(),
                parent_id: Some(id_b),
                shortcut_slot: None,
                created_at: ts(),
                updated_at: ts(),
            },
            Tag {
                id: id_b,
                name: "B".to_string(),
                parent_id: Some(id_a),
                shortcut_slot: None,
                created_at: ts(),
                updated_at: ts(),
            },
            Tag {
                id: id_c,
                name: "C".to_string(),
                parent_id: None,
                shortcut_slot: None,
                created_at: ts(),
                updated_at: ts(),
            },
        ];

        assert!(!would_create_tag_cycle(&tags, id_c, Some(id_a)));
        assert_eq!(expand_tag_descendants(&tags, id_a), vec![id_a, id_b]);
    }

    #[test]
    fn quick_key_slots_maps_one_through_six_only() {
        let t1 = make_tag("Work", None, Some(1));
        let t3 = make_tag("Priority", None, Some(3));
        let t6 = make_tag("Waiting", None, Some(6));
        let t0 = make_tag("Zero", None, Some(0));
        let t7 = make_tag("Seven", None, Some(7));
        let t9 = make_tag("Urgent", None, Some(9));
        let t_dup = make_tag("DuplicateSlot1", None, Some(1));
        let tags = vec![t1.clone(), t3.clone(), t6.clone(), t0, t7, t9, t_dup];

        let slots = quick_key_slots(&tags);
        assert_eq!(
            slots,
            [Some(t1.id), None, Some(t3.id), None, None, Some(t6.id)]
        );
        assert_eq!(tag_for_quick_key(&tags, 1).map(|t| t.id), Some(t1.id));
        assert_eq!(tag_for_quick_key(&tags, 2), None);
        assert_eq!(tag_for_quick_key(&tags, 6).map(|t| t.id), Some(t6.id));
        assert_eq!(tag_for_quick_key(&tags, 0), None);
        assert_eq!(tag_for_quick_key(&tags, 7), None);
        assert_eq!(tag_for_quick_key(&tags, 9), None);

        let bindings = quick_key_bindings(&tags);
        assert_eq!(
            bindings,
            vec![
                QuickKeySlot {
                    slot: 1,
                    tag_id: t1.id,
                    tag_name: "Work".to_string(),
                },
                QuickKeySlot {
                    slot: 3,
                    tag_id: t3.id,
                    tag_name: "Priority".to_string(),
                },
                QuickKeySlot {
                    slot: 6,
                    tag_id: t6.id,
                    tag_name: "Waiting".to_string(),
                },
            ]
        );

        assert_eq!(validate_quick_key_slot(1), Ok(1));
        assert_eq!(validate_quick_key_slot(6), Ok(6));
        assert!(validate_quick_key_slot(0).is_err());
        assert!(validate_quick_key_slot(7).is_err());
    }

    #[test]
    fn matches_tag_filter_and_semantics_across_inherited_descendants_and_direct_tags() {
        let work = make_tag("Work", None, Some(1));
        let deep_work = make_tag("Deep Work", Some(work.id), None);
        let focus = make_tag("Focus", None, Some(2));
        let tags = vec![work.clone(), deep_work.clone(), focus.clone()];

        let area = make_area(vec![deep_work.id]);
        let task = make_task(Some(TaskParent::Area(area.id)), vec![focus.id]);
        let resolved = resolve_item_tags(&task, &[], std::slice::from_ref(&area));

        // Empty filter matches everything.
        assert!(matches_tag_filter(&resolved, &[], &tags));
        // Parent `#work` matches inherited descendant `#deep-work` AND direct `#focus`.
        assert!(matches_tag_filter(&resolved, &[work.id, focus.id], &tags));
        // Adding an unmatched tag fails AND semantics.
        let other = make_tag("Personal", None, None);
        assert!(!matches_tag_filter(&resolved, &[work.id, other.id], &tags));
    }

    #[test]
    fn resolves_multilevel_project_area_overlap_and_missing_area_dedup() {
        let t_shared = make_tag("Shared", None, None);
        let t_area = make_tag("AreaOnly", None, None);
        let t_proj = make_tag("ProjectOnly", None, None);
        let t_direct = make_tag("DirectOnly", None, None);
        let t_overlap = make_tag("DirectAndArea", None, None);

        let area = make_area(vec![t_shared.id, t_area.id, t_overlap.id, t_shared.id]);
        let project = make_project(Some(area.id), vec![t_shared.id, t_proj.id, t_area.id]);
        let task = make_task(
            Some(TaskParent::Project {
                project_id: project.id,
                heading_id: Some(crate::model::HeadingId::new()),
            }),
            vec![t_direct.id, t_overlap.id, t_proj.id, t_direct.id],
        );
        let original_direct = task.tag_ids.clone();

        let resolved = resolve_item_tags(
            &task,
            std::slice::from_ref(&project),
            std::slice::from_ref(&area),
        );
        assert_eq!(task.tag_ids, original_direct);
        assert_eq!(resolved.direct, vec![t_direct.id, t_overlap.id, t_proj.id]);
        assert_eq!(
            resolved.inherited,
            vec![t_shared.id, t_area.id, t_overlap.id, t_proj.id]
        );
        assert_eq!(
            resolved.effective(),
            vec![t_direct.id, t_overlap.id, t_proj.id, t_shared.id, t_area.id]
        );

        // Project pointing at a missing area still passes its own project tags down to the task.
        let project_missing_area = make_project(Some(AreaId::new()), vec![t_proj.id, t_proj.id]);
        let task_in_missing_area_proj = make_task(
            Some(TaskParent::Project {
                project_id: project_missing_area.id,
                heading_id: None,
            }),
            vec![t_direct.id],
        );
        let resolved_missing_area = resolve_item_tags(
            &task_in_missing_area_proj,
            std::slice::from_ref(&project_missing_area),
            &[],
        );
        assert_eq!(resolved_missing_area.direct, vec![t_direct.id]);
        assert_eq!(resolved_missing_area.inherited, vec![t_proj.id]);
        assert_eq!(
            resolved_missing_area.effective(),
            vec![t_direct.id, t_proj.id]
        );
    }

    #[test]
    fn handles_depth_three_corrupted_cycle_and_branching_descendants() {
        let id_a = TagId::new();
        let id_b = TagId::new();
        let id_c = TagId::new();
        let id_d = TagId::new();
        let corrupted = vec![
            Tag {
                id: id_a,
                name: "A".to_string(),
                parent_id: Some(id_c),
                shortcut_slot: None,
                created_at: ts(),
                updated_at: ts(),
            },
            Tag {
                id: id_b,
                name: "B".to_string(),
                parent_id: Some(id_a),
                shortcut_slot: None,
                created_at: ts(),
                updated_at: ts(),
            },
            Tag {
                id: id_c,
                name: "C".to_string(),
                parent_id: Some(id_b),
                shortcut_slot: None,
                created_at: ts(),
                updated_at: ts(),
            },
            Tag {
                id: id_d,
                name: "D".to_string(),
                parent_id: None,
                shortcut_slot: None,
                created_at: ts(),
                updated_at: ts(),
            },
        ];

        assert!(!would_create_tag_cycle(&corrupted, id_d, Some(id_a)));
        assert!(would_create_tag_cycle(&corrupted, id_a, Some(id_b)));
        assert_eq!(
            expand_tag_descendants(&corrupted, id_a),
            vec![id_a, id_b, id_c]
        );

        // Clean 4-level branching hierarchy: root -> {b1 -> {g1 -> gg1}, b2}.
        let root = make_tag("Work", None, Some(1));
        let b1 = make_tag("Eng", Some(root.id), None);
        let b2 = make_tag("Ops", Some(root.id), None);
        let g1 = make_tag("Rust", Some(b1.id), None);
        let gg1 = make_tag("Wasm", Some(g1.id), None);
        let tree = vec![
            root.clone(),
            b1.clone(),
            b2.clone(),
            g1.clone(),
            gg1.clone(),
        ];

        assert!(would_create_tag_cycle(&tree, root.id, Some(gg1.id)));
        assert!(validate_tag_parent(&tree, root.id, Some(gg1.id)).is_err());
        assert_eq!(
            expand_tag_descendants(&tree, root.id),
            vec![root.id, b1.id, b2.id, g1.id, gg1.id]
        );
    }

    #[test]
    fn conformance_vector_02_tag_cases() {
        let suite: ConformanceSuite<TagsAndSearchInput, TagsAndSearchExpected> =
            serde_json::from_str(VECTOR_02_JSON).expect("vector 02 JSON should deserialize");
        assert_eq!(suite.suite_id, "02-tags-and-search");

        let tag_cases: Vec<_> = suite
            .cases
            .iter()
            .filter(|case| !case.input.tag_filter_ids.is_empty())
            .collect();
        assert_eq!(tag_cases.len(), 3, "expected ts-01, ts-02, ts-03 tag cases");

        for case in tag_cases {
            let state = &case.input.state;

            // 1. Verify expanded_tag_groups exact match.
            let actual_groups = expand_tag_groups(&state.tags, &case.input.tag_filter_ids);
            assert_eq!(
                actual_groups, case.expected.expanded_tag_groups,
                "case {} expanded_tag_groups mismatch",
                case.id
            );

            // 2. Verify direct / inherited / effective tags for asserted tasks.
            for expected_eff in &case.expected.effective_tags_by_task {
                let task = state
                    .tasks
                    .iter()
                    .find(|t| t.id == expected_eff.task_id)
                    .expect("asserted task must exist in snapshot");
                let resolved = resolve_item_tags(task, &state.projects, &state.areas);
                assert_eq!(
                    resolved.direct, expected_eff.direct_tag_ids,
                    "case {} task {} direct_tag_ids mismatch",
                    case.id, expected_eff.task_id
                );
                assert_eq!(
                    resolved.inherited, expected_eff.inherited_tag_ids,
                    "case {} task {} inherited_tag_ids mismatch",
                    case.id, expected_eff.task_id
                );
                assert_eq!(
                    resolved.effective(),
                    expected_eff.effective_tag_ids,
                    "case {} task {} effective_tag_ids mismatch",
                    case.id,
                    expected_eff.task_id
                );
            }

            // 3. Verify AND filter across all tasks in snapshot.
            let matched_tasks: Vec<TaskId> = state
                .tasks
                .iter()
                .filter(|task| {
                    let resolved = resolve_item_tags(task, &state.projects, &state.areas);
                    matches_tag_filter(&resolved, &case.input.tag_filter_ids, &state.tags)
                })
                .map(|task| task.id)
                .collect();
            assert_eq!(
                matched_tasks, case.expected.matched_task_ids,
                "case {} matched_task_ids mismatch",
                case.id
            );
        }
    }
}
